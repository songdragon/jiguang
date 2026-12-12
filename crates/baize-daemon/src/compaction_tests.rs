use super::*;

#[test]
fn review_turns_keep_protected_and_retained_sources_visible_and_summary_validation_is_shared() {
    let (session, events) = fixture();
    let p = plan(&session, &events, &[events[6].id.clone()]).unwrap();
    assert_eq!(p.review_turns.len(), 10);
    assert_eq!(p.review_turns[1]["protection"], "failed");
    assert_eq!(p.review_turns[2]["retained"], true);
    assert_eq!(p.review_turns[2]["can_retain"], true);
    assert_eq!(
        p.review_turns[2]["source_event_ids"][0],
        json!(events[6].id)
    );
    assert_eq!(p.review_turns[9]["can_retain"], false);
    assert_eq!(p.review_turns[9]["protection"], "recent");
    assert_eq!(
        validate_summary("  Reviewed 中文  ".into()).unwrap(),
        "Reviewed 中文"
    );
    for text in ["".into(), "TOKEN=private".into(), "中".repeat(8001)] {
        assert!(validate_summary(text).is_err());
    }
}

#[test]
fn review_distinguishes_missing_terminal_evidence_and_legacy_canceled_completions() {
    let (session, mut events) = fixture();
    events[2].payload = json!({"status":"canceled"});
    let missing = events[8].id.clone();
    events.retain(|event| event.id != missing);
    let p = plan(&session, &events, &[]).unwrap();
    assert_eq!(p.review_turns[0]["protection"], "canceled");
    assert_eq!(p.review_turns[2]["protection"], "unknown");
    assert!(!p.source_event_ids.contains(&events[0].id));
    assert!(!p.source_event_ids.contains(&events[6].id));
}

fn fixture() -> (TaskSession, Vec<BaizeEvent>) {
    let now = chrono::Utc::now();
    let session = TaskSession {
        id: TaskSessionId::new(),
        workspace_id: baize_core::WorkspaceId::new(),
        objective: "ongoing work".into(),
        active_provider_id: None,
        provider_native_session_ids: Default::default(),
        continuity: Default::default(),
        status: baize_core::TaskSessionStatus::Running,
        created_at: now,
        updated_at: now,
    };
    let mut events = vec![];
    for index in 0..10 {
        events.push(BaizeEvent::new(
            "session.agent.started",
            json!({"prompt":format!("request {index}: {}","old discussion ".repeat(400))}),
        ));
        events.push(BaizeEvent::new(
            "session.agent.output",
            json!({"text":format!("suggestion {index}")}),
        ));
        events.push(BaizeEvent::new(
            if index == 1 {
                "session.agent.failed"
            } else {
                "session.agent.completed"
            },
            json!({}),
        ));
    }
    (session, events)
}

#[test]
fn plan_preserves_recent_failed_and_explicitly_retained_turns_and_binds_all_history() {
    let (session, events) = fixture();
    let p = plan(&session, &events, &[events[6].id.clone()]).unwrap();
    assert_eq!(p.status, "ready");
    assert!(p.candidate_is_excerpt);
    assert!(!p.source_event_ids.contains(&events[3].id));
    assert!(!p.source_event_ids.contains(&events[6].id));
    assert!(!p.source_event_ids.contains(&events[7].id));
    assert!(!p.source_event_ids.contains(&events[18].id));
    assert_eq!(p.source_event_ids.len(), 8);
    assert!(plan(&session, &events, &[EventId::new()]).is_err());
    assert!(plan(
        &session,
        &events,
        &[events[0].id.clone(), events[0].id.clone()]
    )
    .is_err());
    let mut changed = events.clone();
    changed[0].payload["prompt"] = "changed".into();
    assert_ne!(
        p.plan_id,
        plan(&session, &changed, &[events[6].id.clone()])
            .unwrap()
            .plan_id
    );
}

#[test]
fn planning_unknown_execution_is_blocked_and_never_leaks_sensitive_source_lines() {
    let (mut session, mut events) = fixture();
    events[0].payload["prompt"] = "TOKEN=private\nAuthorization: secret-fixture".into();
    session.continuity.active_turn = Some(baize_core::ExecutionAttempt {
        id: EventId::new(),
        provider_id: baize_core::ProviderId("offline".into()),
        uncertain: true,
    });
    let p = plan(&session, &events, &[]).unwrap();
    assert_eq!(p.status, "blocked");
    assert!(!serde_json::to_string(&p)
        .unwrap()
        .contains("secret-fixture"));
    assert!(plan(&session, &[], &[])
        .unwrap()
        .source_event_ids
        .is_empty());
}

#[test]
fn local_parser_requires_exact_apply_source_and_revoke_identifiers() {
    assert!(
        matches!(parse("apply-edited reviewed evt_keep\nReviewed custom summary").unwrap(),Request::Apply {summary:Some(text),..} if text=="Reviewed custom summary")
    );
    assert!(parse("apply-edited reviewed without-newline").is_err());
    assert!(
        matches!(parse("plan evt_keep").unwrap(),Request::Plan {keep_event_ids} if keep_event_ids[0].0=="evt_keep")
    );
    assert!(
        matches!(parse("apply reviewed evt_keep").unwrap(),Request::Apply {plan_id,confirm_summary:true,confirm_resolved:true,..} if plan_id=="reviewed")
    );
    for command in [
        "apply",
        "source",
        "source a b",
        "revoke",
        "history extra",
        "unexpected",
    ] {
        assert!(parse(command).is_err(), "{command}");
    }
    assert!(matches!(parse("history").unwrap(), Request::History));
    assert!(matches!(
        parse("revoke evt_exact").unwrap(),
        Request::Revoke { .. }
    ));
}
