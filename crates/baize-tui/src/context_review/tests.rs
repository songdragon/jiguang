use super::*;
use ratatui::backend::TestBackend;

fn fixture() -> TuiState {
    let mut state = TuiState {
        workspace_id: Some("ws_test".into()),
        session_id: Some("task_test".into()),
        input: "Composer 中文 draft".into(),
        image_paths: vec!["keep.png".into()],
        ..Default::default()
    };
    state.runtime_policy = Some(RuntimePolicyView {
        native_control: json!({"context_workbench":1}),
        command_policy: "ask".into(),
        execution_mode: "assisted".into(),
        checkpoint_policy: "none".into(),
        sticky_window_minutes: 0,
        quota_switch_threshold_percent: 0,
        failure_threshold_count: 0,
    });
    state.providers = vec!["codex".into(), "antigravity".into()];
    let (_, receiver) = mpsc::channel();
    let mut busy = Some(UiTask { receiver });
    open(&mut state, &mut busy);
    let r = state.ui.context_review.as_mut().unwrap();
    r.next = None;
    r.draft.summary = "Reviewed archive".into();
    r.plan = json!({"status":"ready","plan_id":"exact-plan","candidate_summary":"Candidate local excerpt","source_event_ids":["evt_user","evt_assistant"],"review_turns":[{"number":1,"source_event_ids":["evt_user","evt_assistant"],"can_retain":true,"protection":"candidate","preview":"old user request"},{"number":2,"source_event_ids":["evt_recent"],"can_retain":false,"protection":"recent","preview":"recent correction"}]});
    state
}

fn press(state: &mut TuiState, code: KeyCode, modifiers: KeyModifiers) {
    let (_, receiver) = mpsc::channel();
    let mut busy = Some(UiTask { receiver });
    handle_key(state, KeyEvent::new(code, modifiers), &mut busy);
}

fn preview(state: &mut TuiState, blocked: bool) {
    let reply = requests::fake_reply(
        state,
        Operation::Preview,
        Ok(
            json!({"plan_id":"exact-plan","before":{"estimated_tokens":9000,"input_budget_tokens":8000,"blocked":true},"after":{"estimated_tokens":2000,"input_budget_tokens":8000,"reserved_output_tokens":4000,"blocked":blocked}}),
        ),
    );
    apply_reply(state, reply);
}

fn draw(state: &TuiState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| super::super::render(f, state)).unwrap();
    format!("{:?}", terminal.backend().buffer())
}

#[test]
fn review_drafts_roundtrip_without_promoting_confirmations_or_receipts() {
    let draft = ReviewDraft {
        summary: "Reviewed 中文\nmore".into(),
        keep: vec!["evt_keep".into()],
        provider: "codex".into(),
        edited: true,
    };
    assert_eq!(
        serde_json::from_value::<ReviewDraft>(json!(draft)).unwrap(),
        draft
    );
    assert_eq!(
        serde_json::from_value::<ReviewDraft>(json!({})).unwrap(),
        ReviewDraft::default()
    );
    assert!(serde_json::from_value::<ReviewDraft>(json!({"keep":7})).is_err());
}

#[test]
fn selecting_all_replaces_only_summary_and_oversized_replacement_keeps_selection() {
    let mut state = fixture();
    state.ui.context_review.as_mut().unwrap().page = Page::Summary;
    press(&mut state, KeyCode::Char('a'), KeyModifiers::CONTROL);
    press(&mut state, KeyCode::Char('z'), KeyModifiers::ALT);
    assert!(state.ui.context_review.as_ref().unwrap().select_all);
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().draft.summary,
        "Reviewed archive"
    );
    paste(&mut state, &"x".repeat(24001));
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(r.select_all);
    assert_eq!(r.draft.summary, "Reviewed archive");
    paste(&mut state, "New reviewed 中文\nsummary");
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().draft.summary,
        "New reviewed 中文\nsummary"
    );
    assert_eq!(state.input, "Composer 中文 draft");
}

#[test]
fn unsupported_daemon_and_missing_session_preserve_composer_without_a_worker() {
    let mut state = TuiState {
        input: "kept".into(),
        ..Default::default()
    };
    let mut task = None;
    open(&mut state, &mut task);
    assert!(task.is_none() && state.ui.context_review.is_none());
    assert!(state
        .ui
        .notice
        .as_deref()
        .unwrap()
        .contains("Restart daemon"));
    state = fixture();
    state.ui.context_review = None;
    state.session_id = None;
    open(&mut state, &mut task);
    assert!(task.is_none() && state.ui.context_review.is_none());
    assert!(state.input.contains("Composer"));
}

#[test]
fn keyboard_retains_whole_turn_and_protected_turns_cannot_be_unprotected() {
    let mut state = fixture();
    preview(&mut state, false);
    press(&mut state, KeyCode::Char(' '), KeyModifiers::NONE);
    let r = state.ui.context_review.as_ref().unwrap();
    assert_eq!(r.draft.keep, ["evt_user"]);
    assert!(!r.preview_current());
    assert_eq!(r.next, Some(Operation::Plan));
    assert_eq!(
        state.ui.context_review_drafts["task_test"].keep,
        ["evt_user"]
    );
    press(&mut state, KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(state
        .ui
        .context_review
        .as_ref()
        .unwrap()
        .draft
        .keep
        .is_empty());
    press(&mut state, KeyCode::Down, KeyModifiers::NONE);
    press(&mut state, KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(state
        .ui
        .context_review
        .as_ref()
        .unwrap()
        .draft
        .keep
        .is_empty());
    assert!(state
        .ui
        .context_review
        .as_ref()
        .unwrap()
        .notice
        .contains("protected"));
    assert_eq!(state.input, "Composer 中文 draft");
    assert_eq!(state.image_paths, [PathBuf::from("keep.png")]);
}

#[test]
fn sources_load_complete_messages_and_late_previous_messages_are_ignored() {
    let mut state = fixture();
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().next,
        Some(Operation::Source("evt_user".into()))
    );
    let reply = requests::fake_reply(
        &mut state,
        Operation::Source("evt_user".into()),
        Ok(json!({"source":{"role":"user"},"text":"full original, including its ending"})),
    );
    press(&mut state, KeyCode::Right, KeyModifiers::NONE);
    apply_reply(&mut state, reply);
    assert!(state.ui.context_review.as_ref().unwrap().source.is_none());
    let reply = requests::fake_reply(
        &mut state,
        Operation::Source("evt_assistant".into()),
        Ok(json!({"source":{"role":"assistant"},"text":"full assistant original"})),
    );
    apply_reply(&mut state, reply);
    assert!(draw(&state, 100, 30).contains("full assistant original"));
}

#[test]
fn independent_multiline_editor_preserves_graphemes_limits_and_main_draft() {
    let mut state = fixture();
    state.ui.context_review.as_mut().unwrap().page = Page::Summary;
    paste(&mut state, "\r\n中文👩‍💻\u{1b}[31m");
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(r.draft.summary.contains("\n中文👩‍💻[31m\n"));
    assert!(!r.draft.summary.contains('\u{1b}'));
    let before = r.draft.summary.clone();
    paste(&mut state, &"x".repeat(24001));
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().draft.summary,
        before
    );
    assert_eq!(state.input, "Composer 中文 draft");
    assert_eq!(state.image_paths, [PathBuf::from("keep.png")]);
    assert!(state.ui.context_review_drafts["task_test"].edited);
}

#[test]
fn budget_target_or_summary_changes_invalidate_preview_and_late_response() {
    let mut state = fixture();
    state.ui.context_review.as_mut().unwrap().page = Page::Budget;
    preview(&mut state, false);
    assert!(state.ui.context_review.as_ref().unwrap().ready_to_apply());
    let reply = requests::fake_reply(
        &mut state,
        Operation::Preview,
        Ok(json!({"plan_id":"exact-plan","after":{"blocked":false}})),
    );
    press(&mut state, KeyCode::Char('p'), KeyModifiers::CONTROL);
    apply_reply(&mut state, reply);
    let r = state.ui.context_review.as_ref().unwrap();
    assert_eq!(r.draft.provider, "antigravity");
    assert!(!r.preview_current());
    assert!(!r.ready_to_apply());
    assert!(r.notice.contains("outdated"));
    preview(&mut state, false);
    state.ui.context_review.as_mut().unwrap().page = Page::Summary;
    paste(&mut state, " corrected");
    assert!(!state.ui.context_review.as_ref().unwrap().preview_current());
}

#[test]
fn application_requires_unblocked_current_preview_and_two_unchecked_acknowledgements() {
    let mut state = fixture();
    state.ui.context_review.as_mut().unwrap().page = Page::Budget;
    preview(&mut state, true);
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(state.ui.context_review.as_ref().unwrap().confirm.is_none());
    state.ui.context_review.as_mut().unwrap().next = None;
    preview(&mut state, false);
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        state
            .ui
            .context_review
            .as_ref()
            .unwrap()
            .confirm
            .as_ref()
            .unwrap()
            .checks,
        [false, false]
    );
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(state.ui.context_review.as_ref().unwrap().next.is_none());
    press(&mut state, KeyCode::Char(' '), KeyModifiers::NONE);
    press(&mut state, KeyCode::Down, KeyModifiers::NONE);
    press(&mut state, KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(draw(&state, 100, 30).contains("Every covered request"));
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    let r = state.ui.context_review.as_mut().unwrap();
    assert_eq!(r.next.take(), Some(Operation::Apply));
    let body = requests::request_body(r, &Operation::Apply).unwrap();
    assert_eq!(body["plan_id"], "exact-plan");
    assert_eq!(body["summary"], "Reviewed archive");
    assert_eq!(body["confirm_summary"], true);
    r.draft.summary.push_str("changed");
    assert!(requests::request_body(r, &Operation::Apply).is_err());
}

#[test]
fn stale_scope_reply_keeps_newer_selection_and_edited_summary() {
    let mut state = fixture();
    let plan = state.ui.context_review.as_ref().unwrap().plan.clone();
    let reply = requests::fake_reply(&mut state, Operation::Plan, Ok(json!({"plan":plan})));
    {
        let r = state.ui.context_review.as_mut().unwrap();
        r.draft.keep.push("evt_user".into());
        r.draft.summary = "newer edited text".into();
        r.draft.edited = true;
    }
    apply_reply(&mut state, reply);
    let r = state.ui.context_review.as_ref().unwrap();
    assert_eq!(r.next, Some(Operation::Plan));
    assert_eq!(r.draft.summary, "newer edited text");
    let reply = requests::fake_reply(&mut state, Operation::Plan, Ok(json!({"plan":plan})));
    apply_reply(&mut state, reply);
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().draft.summary,
        "newer edited text"
    );
}

#[test]
fn changed_session_ignores_reply_and_releases_the_old_pending_request() {
    let mut state = fixture();
    let reply = requests::fake_reply(
        &mut state,
        Operation::Apply,
        Ok(json!({"message":"applied elsewhere"})),
    );
    state.session_id = Some("task_other".into());
    apply_reply(&mut state, reply);
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(r.pending.is_none() && r.write_unknown);
    assert_eq!(r.draft.summary, "Reviewed archive");
    assert_eq!(state.input, "Composer 中文 draft");
}

#[test]
fn old_instance_reply_cannot_replace_reopened_review_state() {
    let mut state = fixture();
    let reply = requests::fake_reply(
        &mut state,
        Operation::History,
        Ok(json!({"compactions":[{"id":"wrong"}]})),
    );
    state.ui.context_review.as_mut().unwrap().instance = "new-instance".into();
    apply_reply(&mut state, reply);
    assert!(state.ui.context_review.as_ref().unwrap().history.is_empty());
}

#[test]
fn write_failure_preserves_draft_and_requires_history_before_another_change() {
    let mut state = fixture();
    let reply = requests::fake_reply(
        &mut state,
        Operation::Apply,
        Err("connection lost after send".into()),
    );
    apply_reply(&mut state, reply);
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(r.write_unknown && !r.ready_to_apply());
    assert_eq!(r.draft.summary, "Reviewed archive");
    state.ui.context_review.as_mut().unwrap().page = Page::Budget;
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(state.ui.context_review.as_ref().unwrap().next.is_none());
    let reply = requests::fake_reply(
        &mut state,
        Operation::History,
        Ok(json!({"compactions":[]})),
    );
    apply_reply(&mut state, reply);
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(!r.write_unknown && r.plan.is_null());
    assert!(requests::request_body(r, &Operation::Apply).is_err());
}

#[test]
fn known_rejection_and_disconnected_worker_keep_review_text_without_claiming_success() {
    let mut state = fixture();
    let reply = requests::fake_reply(
        &mut state,
        Operation::Apply,
        Ok(json!({"error":"plan changed","not_submitted":true})),
    );
    apply_reply(&mut state, reply);
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(!r.write_unknown && r.plan.is_null());
    assert_eq!(r.draft.summary, "Reviewed archive");
    state.ui.context_review.as_mut().unwrap().pending =
        Some((9, Operation::Revoke("evt_version".into())));
    let (_, receiver) = mpsc::channel();
    let mut task = Some(UiTask { receiver });
    poll_ui_task(&mut state, &mut task);
    assert!(task.is_none());
    let r = state.ui.context_review.as_ref().unwrap();
    assert!(r.write_unknown && r.pending.is_none());
}

#[test]
fn versions_only_revoke_active_version_after_explicit_confirmation() {
    let mut state = fixture();
    {
        let r = state.ui.context_review.as_mut().unwrap();
        r.page = Page::History;
        r.history = vec![
            json!({"id":"evt_active","active":true,"summary":"reviewed"}),
            json!({"id":"evt_old","active":false}),
        ];
        r.version = 1;
    }
    press(&mut state, KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert!(state.ui.context_review.as_ref().unwrap().confirm.is_none());
    press(&mut state, KeyCode::Up, KeyModifiers::NONE);
    press(&mut state, KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert!(draw(&state, 100, 30).contains("cannot be erased"));
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(state.ui.context_review.as_ref().unwrap().next.is_none());
    press(&mut state, KeyCode::Char(' '), KeyModifiers::NONE);
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().next,
        Some(Operation::Revoke("evt_active".into()))
    );
}

#[test]
fn compact_screen_and_exit_shortcuts_never_bypass_review_confirmation() {
    let mut state = fixture();
    preview(&mut state, false);
    state.ui.context_review.as_mut().unwrap().page = Page::Budget;
    state.ui.terminal_size = (40, 12);
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(state.ui.context_review.as_ref().unwrap().confirm.is_none());
    assert!(draw(&state, 40, 12).contains("Resize"));
    state.ui.context_review.as_mut().unwrap().page = Page::Summary;
    let draft = state.ui.context_review.as_ref().unwrap().draft.clone();
    paste(&mut state, "invisible paste");
    assert_eq!(state.ui.context_review.as_ref().unwrap().draft, draft);
    let (mut prompt, mut task) = (None, None);
    for ch in ['q', 'c', 'c'] {
        assert!(!super::super::handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL),
            &mut prompt,
            &mut task
        )
        .unwrap());
    }
    assert_eq!(state.ui.overlay, Some(Overlay::Quit));
    super::super::handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut prompt,
        &mut task,
    )
    .unwrap();
    assert_eq!(state.ui.overlay, Some(Overlay::ContextReview));
    assert_eq!(state.input, "Composer 中文 draft");
}

#[test]
fn every_page_renders_at_supported_sizes_and_esc_preserves_draft() {
    let mut state = fixture();
    preview(&mut state, false);
    for page in [Page::Sources, Page::Summary, Page::Budget, Page::History] {
        state.ui.context_review.as_mut().unwrap().page = page;
        for (w, h) in [(64, 20), (80, 24), (112, 38)] {
            assert!(draw(&state, w, h).contains("Context workbench"));
        }
    }
    let text = state
        .ui
        .context_review
        .as_ref()
        .unwrap()
        .draft
        .summary
        .clone();
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(state.ui.overlay.is_none());
    assert_eq!(
        state.ui.context_review.as_ref().unwrap().draft.summary,
        text
    );
}

#[test]
fn review_draft_and_main_draft_survive_restart_with_version_three_cache() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("drafts.json");
    let mut state = fixture();
    state.ui.context_review.as_mut().unwrap().page = Page::Summary;
    let mut store = DraftStore::open(path.clone(), "workspace".into(), &mut state).unwrap();
    state.input = "Composer 中文 draft".into();
    state.image_paths = vec!["keep.png".into()];
    paste(&mut state, "\nreview after restart");
    store.checkpoint(&mut state);
    assert!(state.ui.drafts_persisted);
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], 3);
    let mut restored = TuiState {
        session_id: Some("task_test".into()),
        ..Default::default()
    };
    DraftStore::open(path.clone(), "workspace".into(), &mut restored).unwrap();
    assert_eq!(restored.input, "Composer 中文 draft");
    assert_eq!(restored.image_paths, [PathBuf::from("keep.png")]);
    assert!(restored.ui.context_review_drafts["task_test"]
        .summary
        .contains("review after restart"));
    assert!(restored.ui.context_review.is_none());
    let mut malformed = saved;
    malformed["workspaces"]["workspace"]["context_reviews"]["task_test"]["summary"] =
        json!("x".repeat(24001));
    let malformed_bytes = serde_json::to_vec(&malformed).unwrap();
    std::fs::write(&path, &malformed_bytes).unwrap();
    assert!(DraftStore::open(path.clone(), "workspace".into(), &mut TuiState::default()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), malformed_bytes);
}
