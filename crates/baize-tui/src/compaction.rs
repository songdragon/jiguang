use super::*;

pub(super) fn require_compaction_runtime(value: &Value) -> Result<()> {
    anyhow::ensure!(
        value["runtime"]["capabilities"]["context_compaction"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "Restart daemon with context compaction support; no operation submitted"
    );
    Ok(())
}

pub(super) fn compaction_lines(value: &Value) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(
        "REVIEW LONG-SESSION CONTEXT",
        Style::default().fg(Color::Cyan),
    )];
    if let Some(plan) = value.get("plan") {
        lines.push(Line::raw(format!(
            "{} · {} candidate sources; {} protected sources",
            plan["status"].as_str().unwrap_or("unknown"),
            plan["source_event_ids"].as_array().map_or(0, Vec::len),
            plan["protected_event_ids"].as_array().map_or(0, Vec::len)
        )));
        lines.push(Line::styled(
            "Draft excerpts: review the full originals and edit the summary if needed.",
            Style::default().fg(Color::Yellow),
        ));
        lines.extend(
            plan["warning"]
                .as_str()
                .unwrap_or("")
                .lines()
                .map(|s| Line::raw(s.to_string())),
        );
        lines.push(Line::raw("CANDIDATE SUMMARY (local; no model call)"));
        lines.extend(
            plan["candidate_summary"]
                .as_str()
                .unwrap_or("")
                .lines()
                .map(|s| Line::raw(s.to_string())),
        );
        lines.push(Line::raw(
            "SOURCES · /compact source <event-id> reads the full original",
        ));
        if let Some(sources) = plan["sources"].as_array() {
            for source in sources {
                lines.push(Line::raw(format!(
                    "{} {} ({} chars): {}",
                    source["event_id"].as_str().unwrap_or("?"),
                    source["role"].as_str().unwrap_or("?"),
                    source["characters"],
                    source["preview"].as_str().unwrap_or("")
                )));
            }
        }
        lines.push(Line::raw(
            "Keep unfinished requests: /compact plan <keep-source-id ...>",
        ));
        if plan["status"] == "ready" {
            lines.push(Line::raw(format!(
                "Only after review, confirming all covered requests resolved: /compact apply {} {}",
                plan["plan_id"].as_str().unwrap_or("?"),
                plan["keep_event_ids"]
                    .as_array()
                    .map(|ids| ids
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "))
                    .unwrap_or_default()
            )));
            lines.push(Line::raw("Edit in composer: /compact apply-edited <plan-id> [keep-source-id ...], then Alt-Enter and the reviewed summary."));
            lines.push(Line::raw("Or CLI: baize context <session-id> apply <plan-id> --summary-file <file> --confirm-resolved --confirm-summary (repeat --keep IDs)"));
        }
    }
    if let Some(text) = value["text"].as_str() {
        lines.push(Line::raw(format!(
            "Original {} (sensitive lines redacted)",
            value["source"]["event_id"].as_str().unwrap_or("?")
        )));
        lines.extend(text.lines().map(|s| Line::raw(s.to_string())));
    }
    if let Some(entries) = value["compactions"].as_array() {
        for entry in entries {
            lines.push(Line::raw(format!(
                "{} · active={} · {} sources",
                entry["id"].as_str().unwrap_or("?"),
                entry["active"],
                entry["source_event_ids"].as_array().map_or(0, Vec::len)
            )));
            lines.extend(
                entry["summary"]
                    .as_str()
                    .unwrap_or("")
                    .lines()
                    .map(|s| Line::raw(s.to_string())),
            );
        }
    }
    lines.push(Line::raw(
        "/compact history · /compact revoke <active-id> restores original context requirements",
    ));
    for line in &mut lines {
        for span in &mut line.spans {
            span.content = safe_output_text(&span.content).into();
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    #[test]
    fn renders_review_sources_warnings_and_exact_apply_without_consuming_the_draft() {
        let mut state = TuiState {
            session_id: Some("task_test".into()),
            input: "unsent draft".into(),
            ..Default::default()
        };
        apply_action(
            &mut state,
            ActionResult {
                action: Action::Compaction,
                session_id: Some("task_test".into()),
                workspace_id: None,
                response: json!({"plan":{"status":"ready","plan_id":"exact-plan","candidate_summary":"old discussion","warning":"Review first","source_event_ids":["evt_old"],"protected_event_ids":["evt_recent"],"sources":[{"event_id":"evt_old","role":"user","preview":"old discussion","characters":100}]}}),
                extra: Value::Null,
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 40)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    Paragraph::new(compaction_lines(&state.ui.context)),
                    frame.area(),
                )
            })
            .unwrap();
        let text = format!("{:?}", terminal.backend().buffer());
        assert!(
            text.contains("/compact apply exact-plan")
                && text.contains("evt_old")
                && text.contains("no model call")
        );
        assert_eq!(state.input, "unsent draft");
        assert!(require_compaction_runtime(
            &json!({"runtime":{"capabilities":{"context_compaction":1}}})
        )
        .is_ok());
        assert!(require_compaction_runtime(
            &json!({"runtime":{"capabilities":{"session_continuity":3}}})
        )
        .is_err());
    }
    #[test]
    fn unavailable_daemon_and_stale_session_do_not_replace_review_or_draft() {
        let mut state = TuiState {
            session_id: Some("task_current".into()),
            input: "keep draft".into(),
            ..Default::default()
        };
        let mut task = None;
        request_action(&mut state, &mut task, Action::Compaction);
        assert!(task.is_none());
        state.ui.context = json!({"keep":true});
        apply_action(
            &mut state,
            ActionResult {
                action: Action::Compaction,
                session_id: Some("task_stale".into()),
                workspace_id: None,
                response: json!({"plan":{}}),
                extra: Value::Null,
            },
        );
        assert_eq!(state.ui.context["keep"], true);
        assert_eq!(state.input, "keep draft");
    }

    #[test]
    fn history_and_source_render_identifiers_that_can_be_used_in_local_commands() {
        let value = json!({
            "compactions":[{"id":"evt_reviewed","active":true,"source_event_ids":["evt_original"],"summary":"Reviewed history"}],
            "source":{"event_id":"evt_original"},"text":"Original request"
        });
        let mut terminal = Terminal::new(TestBackend::new(110, 20)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new(compaction_lines(&value)), frame.area());
            })
            .unwrap();
        let text = format!("{:?}", terminal.backend().buffer());
        assert!(text.contains("evt_reviewed · active=true"));
        assert!(text.contains("Original evt_original (sensitive lines redacted)"));
    }

    #[test]
    fn blocked_or_empty_plans_explain_the_state_without_offering_apply_commands() {
        for status in ["blocked", "empty"] {
            let value = json!({"plan":{"status":status,"plan_id":"unusable-plan","warning":"Review execution and history first"}});
            let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
            terminal
                .draw(|frame| {
                    frame.render_widget(Paragraph::new(compaction_lines(&value)), frame.area());
                })
                .unwrap();
            let text = format!("{:?}", terminal.backend().buffer());
            assert!(text.contains(status));
            assert!(text.contains("Review execution and history first"));
            assert!(!text.contains("/compact apply"));
            assert!(!text.contains("--confirm-resolved"));
        }
    }
}
