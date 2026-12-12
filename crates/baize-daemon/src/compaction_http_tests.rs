use super::*;
use crate::helpers::with_store;

#[path = "compaction_workbench_tests.rs"]
mod workbench;

#[tokio::test]
async fn revocation_keeps_execution_entry_change_protection_and_never_dispatches() {
    let (mut state, _, _data, _project, executor, id, _) = setup().await;
    state
        .config
        .context
        .provider_token_budgets
        .insert("codex".into(), 1_000_000);
    let app = router(state.clone());
    let path = format!("/sessions/{id}/compaction");
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    let applied = api(&app, Method::POST, &path, json!({"action":"apply","plan_id":plan["plan"]["plan_id"],"summary":"Reviewed resolved archive","confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(applied.0, StatusCode::OK);
    assert_eq!(
        prompt(&app, &id, "codex", "first").await["turn_status"],
        "completed"
    );
    let receipt = with_store(&state, |store| {
        let mut session = store.get_task_session(&TaskSessionId(id.clone()))?.unwrap();
        session
            .continuity
            .checkpoints
            .get_mut("codex")
            .unwrap()
            .execution_identity = "previous execution entry".into();
        let receipt = session.continuity.checkpoints["codex"].clone();
        store.upsert_task_session(&session)?;
        Ok(receipt)
    })
    .unwrap();
    let preview_path = format!("/sessions/{id}/context-preview");
    assert_eq!(
        api(&app, Method::GET, &preview_path, json!(null)).await.1["context"]["blocked"],
        true
    );
    let revoked = api(
        &app,
        Method::POST,
        &path,
        json!({"action":"revoke","compaction_id":applied.1["result"]["compaction"]["id"]}),
    )
    .await;
    assert_eq!(revoked.0, StatusCode::OK);
    let preview = api(&app, Method::GET, &preview_path, json!(null)).await.1;
    assert_eq!(
        preview["context"]["blocked"], true,
        "revocation must not authorize resuming an old native ID through a changed entry"
    );
    assert!(preview["context"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap().contains("Execution entry changed")));
    assert_eq!(
        revoked.1["continuity"]["checkpoints"]["codex"],
        json!(receipt)
    );
    let rejected = api(
        &app,
        Method::POST,
        &format!("/sessions/{id}/prompt"),
        json!({"provider_id":"codex","prompt":"must remain blocked"}),
    )
    .await;
    assert_eq!(rejected.0, StatusCode::CONFLICT);
    assert_eq!(rejected.1["not_submitted"], true);
    assert_eq!(executor.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn revocation_replays_originals_after_restart_until_a_new_native_receipt() {
    let (mut state, _, data, _project, executor, id, ids) = setup().await;
    state
        .config
        .context
        .provider_token_budgets
        .insert("codex".into(), 1_000_000);
    let app = router(state.clone());
    let path = format!("/sessions/{id}/compaction");
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    let applied = api(&app, Method::POST, &path, json!({"action":"apply","plan_id":plan["plan"]["plan_id"],"summary":"Reviewed resolved archive","confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(applied.0, StatusCode::OK);
    let first = prompt(&app, &id, "codex", "first").await;
    let receipt = first["continuity"]["checkpoints"]["codex"].clone();
    let revoked = api(
        &app,
        Method::POST,
        &path,
        json!({"action":"revoke","compaction_id":applied.1["result"]["compaction"]["id"]}),
    )
    .await;
    assert_eq!(revoked.0, StatusCode::OK);
    assert_eq!(revoked.1["continuity"]["checkpoints"]["codex"], receipt);
    let app = router(AppState::with_executor(
        state.config.clone(),
        EventStore::open(data.path().join("baize.db")).unwrap(),
        executor,
    ));
    let preview_path = format!("/sessions/{id}/context-preview");
    let preview = api(&app, Method::GET, &preview_path, json!(null)).await.1;
    assert_eq!(preview["context"]["strategy"], "FullContextPack");
    assert_eq!(preview["context"]["blocked"], false);
    assert!(preview["context"]["compaction_id"].is_null());
    assert!(preview["context"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["event_id"] == json!(ids[0]) && s["included"] == true));
    let next = prompt(&app, &id, "codex", "confirm originals").await;
    assert_eq!(next["turn_status"], "completed");
    assert_eq!(next["native_session_id"], first["native_session_id"]);
    assert_eq!(next["context"]["strategy"], "FullContextPack");
    assert!(next["continuity"]["checkpoints"]["codex"]["compaction_id"].is_null());
    assert_eq!(
        api(&app, Method::GET, &preview_path, json!(null)).await.1["context"]["strategy"],
        "CrossProviderDelta"
    );
}

#[tokio::test]
async fn concurrent_apply_commits_one_version_and_stale_peer_conflicts() {
    let (_state, app, _data, _project, _executor, id, _) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    let body = json!({"action":"apply","plan_id":plan["plan"]["plan_id"],"confirm_resolved":true,"confirm_summary":true});
    let (a, b) = tokio::join!(
        api(&app, Method::POST, &path, body.clone()),
        api(&app, Method::POST, &path, body)
    );
    let mut statuses = vec![a.0.as_u16(), b.0.as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    assert_eq!(
        api(&app, Method::POST, &path, json!({"action":"history"}))
            .await
            .1["compactions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn changed_native_reference_replays_summary_without_assuming_old_original_coverage() {
    let (state, app, _data, _project, _executor, id, _) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    let applied=api(&app,Method::POST,&path,json!({"action":"apply","plan_id":plan["plan"]["plan_id"],"summary":"Reviewed resolved archive","confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(applied.0, StatusCode::OK);
    assert_eq!(
        prompt(&app, &id, "codex", "first").await["turn_status"],
        "completed"
    );
    with_store(&state, |store| {
        let mut s = store.get_task_session(&TaskSessionId(id.clone()))?.unwrap();
        s.provider_native_session_ids
            .insert("codex".into(), "replacement-native".into());
        store.upsert_task_session(&s)
    })
    .unwrap();
    let preview = api(
        &app,
        Method::GET,
        &format!("/sessions/{id}/context-preview"),
        json!(null),
    )
    .await
    .1;
    assert_eq!(preview["context"]["strategy"], "FullContextPack");
    assert_eq!(
        preview["context"]["compaction_id"],
        applied.1["result"]["compaction"]["id"]
    );
    assert_eq!(preview["context"]["blocked"], false);
    assert!(preview["prompt_preview"]
        .as_str()
        .unwrap()
        .contains("Reviewed resolved archive"));
}

#[tokio::test]
async fn storage_failure_rolls_back_compaction_and_event_together() {
    let (state, app, data, _project, executor, id, _) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    rusqlite::Connection::open(data.path().join("baize.db")).unwrap().execute_batch("create trigger reject_compaction before insert on events when NEW.event_type='session.context.compacted' begin select raise(abort,'fixture persistence failure'); end;").unwrap();
    let failed=api(&app,Method::POST,&path,json!({"action":"apply","plan_id":plan["plan"]["plan_id"],"confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(failed.0, StatusCode::INTERNAL_SERVER_ERROR);
    let s = with_store(&state, |s| s.get_task_session(&TaskSessionId(id.clone())))
        .unwrap()
        .unwrap();
    assert!(s.continuity.compactions.is_empty() && s.continuity.checkpoints.is_empty());
    assert!(!with_store(&state, |s| s.list_events_for_session(
        &TaskSessionId(id),
        Some(1000),
        None
    ))
    .unwrap()
    .iter()
    .any(|e| e.event_type == "session.context.compacted"));
    assert!(executor.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn retaining_a_previously_summarized_request_restores_original_delivery_even_after_receipt() {
    let (_state, app, _data, _project, _executor, id, ids) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let first = api(&app, Method::GET, &path, json!(null)).await.1;
    let applied=api(&app,Method::POST,&path,json!({"action":"apply","plan_id":first["plan"]["plan_id"],"summary":"Reviewed resolved background","confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(applied.0, StatusCode::OK);
    assert_eq!(
        prompt(&app, &id, "codex", "continue").await["turn_status"],
        "completed"
    );
    let next = api(
        &app,
        Method::POST,
        &path,
        json!({"action":"plan","keep_event_ids":[ids[0]]}),
    )
    .await
    .1;
    let applied=api(&app,Method::POST,&path,json!({"action":"apply","plan_id":next["plan"]["plan_id"],"keep_event_ids":[ids[0]],"summary":"Other resolved background","confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(applied.0, StatusCode::OK);
    let preview = api(
        &app,
        Method::GET,
        &format!("/sessions/{id}/context-preview"),
        json!(null),
    )
    .await
    .1;
    assert_eq!(
        preview["context"]["blocked"], true,
        "a newly retained large original must not disappear behind the old receipt"
    );
    assert!(preview["context"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["event_id"] == json!(ids[0]) && s["included"] == true));
}

async fn setup() -> (
    AppState,
    Router,
    tempfile::TempDir,
    tempfile::TempDir,
    Arc<ContinuityExecutor>,
    String,
    Vec<baize_core::EventId>,
) {
    let (mut state, _, data, project, executor) = environment();
    state
        .config
        .context
        .provider_token_budgets
        .insert("codex".into(), 8000);
    state
        .config
        .context
        .provider_token_budgets
        .insert("antigravity".into(), 8000);
    let app = router(state.clone());
    let (_, session) = setup_workspace_and_session(&app, &project).await;
    let mut ids = vec![];
    for index in 0..12 {
        for (kind, payload) in [
            (
                "session.agent.started",
                json!({"prompt":if index<8 {format!("resolved {index}: {}","historical discussion ".repeat(2000))}else{format!("recent correction {index}")}}),
            ),
            (
                "session.agent.output",
                json!({"text":"historical agent suggestion"}),
            ),
            ("session.agent.completed", json!({})),
        ] {
            let mut event = baize_core::BaizeEvent::new(kind, payload);
            event.session_id = Some(TaskSessionId(session.clone()));
            if kind == "session.agent.started" {
                ids.push(event.id.clone());
            }
            state.record_event(event);
        }
    }
    (state, app, data, project, executor, session, ids)
}

#[tokio::test]
async fn over_budget_history_compacts_then_survives_restart_and_a_b_a_with_separate_receipts() {
    let (state, app, data, _project, executor, id, ids) = setup().await;
    let preview_path = format!("/sessions/{id}/context-preview");
    let path = format!("/sessions/{id}/compaction");
    assert_eq!(
        api(&app, Method::GET, &preview_path, json!(null)).await.1["context"]["blocked"],
        true
    );
    let plan = api(&app, Method::GET, &path, json!(null)).await;
    assert_eq!(plan.0, StatusCode::OK);
    let token = plan.1["plan"]["plan_id"].clone();
    assert!(executor.requests.lock().unwrap().is_empty());
    let source = api(
        &app,
        Method::POST,
        &path,
        json!({"action":"source","event_id":ids[0]}),
    )
    .await;
    assert!(source.1["text"].as_str().unwrap().contains("resolved 0"));
    let changed=api(&app,Method::POST,&path,json!({"action":"apply","plan_id":token,"summary":"Resolved background: keep the agreed API; historical suggestions are background.","confirm_resolved":true,"confirm_summary":true})).await;
    assert_eq!(changed.0, StatusCode::OK, "{}", changed.1);
    assert_eq!(changed.1["continuity"]["checkpoints"], json!({}));
    let compact = changed.1["result"]["compaction"]["id"].clone();
    let preview = api(&app, Method::GET, &preview_path, json!(null)).await.1;
    assert_eq!(preview["context"]["blocked"], false, "{preview}");
    assert_eq!(preview["context"]["compaction_id"], compact);
    assert!(!preview["context"]["omitted_event_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(ids[0])));
    assert!(preview["prompt_preview"]
        .as_str()
        .unwrap()
        .contains("recent correction 11"));
    let first = prompt(&app, &id, "codex", "continue A").await;
    assert_eq!(first["turn_status"], "completed");
    let checkpoint = with_store(&state, |s| s.get_task_session(&TaskSessionId(id.clone())))
        .unwrap()
        .unwrap()
        .continuity
        .checkpoints["codex"]
        .clone();
    assert_eq!(
        checkpoint.compaction_id.as_ref().map(|i| i.0.as_str()),
        compact.as_str()
    );
    assert!(checkpoint.compacted_event_ids.contains(&ids[0]));
    executor.fail_next.store(true, Ordering::SeqCst);
    prompt(&app, &id, "codex", "failure must not acknowledge").await;
    assert_eq!(
        with_store(&state, |s| s.get_task_session(&TaskSessionId(id.clone())))
            .unwrap()
            .unwrap()
            .continuity
            .checkpoints["codex"],
        checkpoint
    );
    assert_eq!(
        prompt(&app, &id, "antigravity", "continue B").await["turn_status"],
        "completed"
    );
    let restarted = AppState::with_executor(
        state.config.clone(),
        EventStore::open(data.path().join("baize.db")).unwrap(),
        executor.clone(),
    );
    let app = router(restarted);
    let last = prompt(&app, &id, "codex", "return A").await;
    assert_eq!(last["native_session_id"], first["native_session_id"]);
    assert_eq!(
        api(&app, Method::POST, &path, json!({"action":"history"}))
            .await
            .1["compactions"][0]["id"],
        compact
    );
    assert_eq!(
        api(
            &app,
            Method::POST,
            &path,
            json!({"action":"revoke","compaction_id":compact})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        api(&app, Method::GET, &preview_path, json!(null)).await.1["context"]["blocked"],
        true
    );
    assert!(api(
        &app,
        Method::POST,
        &path,
        json!({"action":"source","event_id":ids[0]})
    )
    .await
    .1["text"]
        .as_str()
        .unwrap()
        .contains("resolved 0"));
}

#[tokio::test]
async fn stale_unreviewed_active_and_unknown_requests_do_not_change_history_or_receipts() {
    let (state, app, _data, _project, executor, id, ids) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    assert_eq!(
        api(
            &app,
            Method::GET,
            "/sessions/task_missing/compaction",
            json!(null)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let plan = api(
        &app,
        Method::POST,
        &path,
        json!({"action":"plan","keep_event_ids":[ids[0]]}),
    )
    .await
    .1;
    assert!(!plan["plan"]["source_event_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(ids[0])));
    for (token, reviewed) in [
        ("stale".to_string(), true),
        (plan["plan"]["plan_id"].as_str().unwrap().into(), false),
    ] {
        assert_eq!(api(&app,Method::POST,&path,json!({"action":"apply","keep_event_ids":[ids[0]],"plan_id":token,"confirm_resolved":reviewed,"confirm_summary":reviewed})).await.0,StatusCode::CONFLICT);
    }
    with_store(&state, |store| {
        let mut s = store.get_task_session(&TaskSessionId(id.clone()))?.unwrap();
        s.continuity.active_turn = Some(baize_core::ExecutionAttempt {
            id: baize_core::EventId::new(),
            provider_id: ProviderId("codex".into()),
            uncertain: true,
        });
        store.upsert_task_session(&s)
    })
    .unwrap();
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    assert_eq!(plan["plan"]["status"], "blocked");
    assert_eq!(api(&app,Method::POST,&path,json!({"action":"apply","plan_id":plan["plan"]["plan_id"],"confirm_resolved":true,"confirm_summary":true})).await.0,StatusCode::CONFLICT);
    assert!(executor.requests.lock().unwrap().is_empty());
    assert!(
        with_store(&state, |s| s.get_task_session(&TaskSessionId(id)))
            .unwrap()
            .unwrap()
            .continuity
            .compactions
            .is_empty()
    );
}
