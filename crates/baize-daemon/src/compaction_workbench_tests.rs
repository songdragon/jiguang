use super::*;

#[tokio::test]
async fn preview_storage_failures_are_server_errors_without_provider_calls() {
    let (_state, app, data, _project, executor, id, _) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let p = api(&app, Method::GET, &path, json!(null)).await.1;
    rusqlite::Connection::open(data.path().join("baize.db"))
        .unwrap()
        .execute_batch("DROP TABLE route_decisions")
        .unwrap();
    let result = api(&app, Method::POST, &path, json!({"action":"preview","plan_id":p["plan"]["plan_id"],"summary":"Reviewed archive","provider_id":"codex","prompt":"continue"})).await;
    assert_eq!(result.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(executor.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn simulated_budget_is_read_only_and_preserves_receipts_sources_and_events() {
    let (state, app, _data, _project, executor, id, ids) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let plan = api(&app, Method::GET, &path, json!(null)).await.1;
    let before = with_store(&state, |store| {
        Ok((
            store.get_task_session(&TaskSessionId(id.clone()))?,
            store.list_events_for_session(&TaskSessionId(id.clone()), None, None)?,
        ))
    })
    .unwrap();
    let preview = api(&app, Method::POST, &path, json!({"action":"preview","plan_id":plan["plan"]["plan_id"],"summary":"Reviewed resolved archive","provider_id":"codex","prompt":"continue safely"})).await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["read_only"], true);
    assert_eq!(preview.1["simulated"], true);
    assert_eq!(preview.1["before"]["blocked"], true);
    assert_eq!(preview.1["after"]["blocked"], false);
    assert!(preview.1["after"]["compacted_event_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(ids[0])));
    let after = with_store(&state, |store| {
        Ok((
            store.get_task_session(&TaskSessionId(id.clone()))?,
            store.list_events_for_session(&TaskSessionId(id.clone()), None, None)?,
        ))
    })
    .unwrap();
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(after).unwrap()
    );
    assert!(executor.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn preview_rejects_stale_scope_secrets_unsupported_targets_and_unknown_execution() {
    let (state, app, _data, _project, executor, id, ids) = setup().await;
    let path = format!("/sessions/{id}/compaction");
    let p = api(&app, Method::GET, &path, json!(null)).await.1;
    let body = json!({"action":"preview","plan_id":p["plan"]["plan_id"],"summary":"Reviewed resolved archive","provider_id":"codex","prompt":"continue"});
    for (field, value) in [
        ("plan_id", json!("stale")),
        ("summary", json!("TOKEN=secret")),
        ("provider_id", json!("unsupported")),
        ("keep_event_ids", json!([ids[0]])),
    ] {
        let mut invalid = body.clone();
        invalid[field] = value;
        assert_eq!(
            api(&app, Method::POST, &path, invalid).await.0,
            StatusCode::CONFLICT
        );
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
    let p = api(&app, Method::GET, &path, json!(null)).await.1;
    let mut current = body;
    current["plan_id"] = p["plan"]["plan_id"].clone();
    assert_eq!(
        api(&app, Method::POST, &path, current).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(api(&app, Method::POST, "/sessions/missing/compaction", json!({"action":"preview","plan_id":"none","summary":"text","provider_id":"codex","prompt":"continue"})).await.0, StatusCode::NOT_FOUND);
    assert!(executor.requests.lock().unwrap().is_empty());
}
