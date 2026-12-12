use super::*;
use ratatui::widgets::Clear;

pub(crate) fn render(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    frame.render_widget(Clear, area);
    let Some(r) = state.ui.context_review.as_ref() else {
        return;
    };
    if area.width < 64 || area.height < 20 {
        frame.render_widget(Paragraph::new("Context workbench\nResize to at least 64 x 20.\nEsc keeps drafts; Ctrl-Q reviews exit.").wrap(Wrap{trim:false}).block(panel_block("Context workbench",true)),area);
        return;
    }
    let sections = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(7),
        Constraint::Length(if area.width < 90 { 5 } else { 4 }),
    ])
    .split(area);
    let labels = [
        (Page::Sources, "Sources"),
        (Page::Summary, "Summary"),
        (Page::Budget, "Budget"),
        (Page::History, "Versions"),
    ]
    .into_iter()
    .map(|(page, label)| {
        if page == r.page {
            format!("[{label}]")
        } else {
            label.into()
        }
    })
    .collect::<Vec<_>>()
    .join("  ");
    frame.render_widget(
        Paragraph::new(format!(
            "{labels}\nTarget: {} · composer draft and attachments kept",
            safe_output_text(&r.draft.provider)
        ))
        .block(panel_block("Context workbench", true)),
        sections[0],
    );
    if let Some(c) = &r.confirm {
        let mut lines = vec![Line::styled(
            if c.revoke.is_some() {
                "REVOKE ACTIVE SUMMARY"
            } else {
                "APPLY REVIEWED SUMMARY"
            },
            Style::default().fg(Color::Yellow),
        )];
        lines.push(Line::raw(if let Some(id) = &c.revoke {
            format!(
                "Version {} · originals may exceed the budget again",
                short_text(id, 22)
            )
        } else {
            format!(
                "{} source messages · {} explicitly retained turns",
                r.plan["source_event_ids"].as_array().map_or(0, Vec::len),
                r.draft.keep.len()
            )
        }));
        let labels = if c.revoke.is_some() {
            vec!["I understand originals are required again; native memory cannot be erased."]
        } else {
            vec![
                "Every covered request is resolved; unfinished requests are retained.",
                "I reviewed the full sources and this summary is sufficient.",
            ]
        };
        for (index, label) in labels.iter().enumerate() {
            lines.push(Line::raw(format!(
                "{} [{}] {label}",
                if c.selected == index { "›" } else { " " },
                if c.checks[index] { "x" } else { " " }
            )));
        }
        lines.push(Line::raw(""));
        lines.push(Line::raw(
            "Up/down select · Space acknowledge · Enter confirm · Esc back",
        ));
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(panel_block("Explicit confirmation", true)),
            sections[1],
        );
    } else {
        match r.page {
            Page::Sources => {
                let parts =
                    Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)])
                        .split(sections[1]);
                let count = usize::from(parts[0].height.saturating_sub(2));
                let start = r.selected.saturating_sub(count.saturating_sub(1));
                let mut lines = vec![];
                for (index, turn) in r.turns().iter().enumerate().skip(start).take(count) {
                    let kept = turn["source_event_ids"].as_array().is_some_and(|ids| {
                        ids.iter().any(|id| {
                            id.as_str()
                                .is_some_and(|s| r.draft.keep.iter().any(|k| k == s))
                        })
                    });
                    let status = if turn["can_retain"] != true {
                        turn["protection"].as_str().unwrap_or("protected")
                    } else if kept {
                        "KEEP"
                    } else {
                        "summarize"
                    };
                    lines.push(Line::styled(
                        format!(
                            "{} Turn {} · {status} · {}",
                            if index == r.selected { "›" } else { " " },
                            turn["number"],
                            short_text(
                                &safe_output_text(turn["preview"].as_str().unwrap_or("")),
                                usize::from(area.width.saturating_sub(35))
                            )
                        ),
                        if index == r.selected {
                            Style::default().fg(ACCENT)
                        } else {
                            Style::default().fg(TEXT)
                        },
                    ));
                }
                if lines.is_empty() {
                    lines.push(Line::raw(
                        "No dialogue sources. Ctrl-R refreshes the local plan.",
                    ));
                }
                frame.render_widget(
                    Paragraph::new(lines).block(panel_block(
                        "Turns · Space retain · Enter read · Left/right message",
                        true,
                    )),
                    parts[0],
                );
                let source = r.source.as_ref();
                let text=source.and_then(|s|s["text"].as_str()).map(safe_output_text).unwrap_or_else(||"Select a turn and press Enter to read its full original. Space retains the entire turn. Recent, failed and unknown turns are protected.\n\nLocal excerpts may omit details. Review full sources before applying.".into());
                let title = format!(
                    "Original {} · message {} · PgUp/PgDn scroll",
                    source
                        .and_then(|s| s["source"]["role"].as_str())
                        .unwrap_or(""),
                    r.item + 1
                );
                frame.render_widget(
                    Paragraph::new(text)
                        .wrap(Wrap { trim: false })
                        .scroll((r.scroll, 0))
                        .block(panel_block(&title, false)),
                    parts[1],
                );
            }
            Page::Summary => {
                let block =
                    panel_block("Reviewed summary · Ctrl-A select all · Enter newline", true);
                let inner = block.inner(sections[1]);
                let (rows, row, column) =
                    editor::text_rows(&r.draft.summary, r.cursor, inner.width.max(2));
                let start = row.saturating_sub(usize::from(inner.height.saturating_sub(1)));
                frame.render_widget(
                    Paragraph::new(rows.into_iter().map(Line::raw).collect::<Vec<_>>())
                        .style(if r.select_all {
                            Style::default().bg(Color::DarkGray)
                        } else {
                            Style::default()
                        })
                        .scroll((start.min(u16::MAX as usize) as u16, 0))
                        .block(block),
                    sections[1],
                );
                if inner.height > 0 && inner.width > 0 {
                    frame.set_cursor_position((
                        inner.x + column.min(inner.width - 1),
                        inner.y + (row - start) as u16,
                    ));
                }
            }
            Page::Budget => {
                let mut lines=vec![Line::raw(format!("Target: {} · Ctrl-P changes target",safe_output_text(&r.draft.provider))),Line::raw("Baize input estimates; native session usage and image tokens are separate.")];
                if let Some(preview) = r.preview.as_ref().filter(|_| r.preview_current()) {
                    for (key, label) in [("before", "Before"), ("after", "After")] {
                        let v = &preview.value[key];
                        lines.push(Line::raw(format!("{label}: {} estimated / {} input budget · {} reserved output · blocked={}",v["estimated_tokens"],v["input_budget_tokens"],v["reserved_output_tokens"],v["blocked"])));
                        if let Some(warnings) = v["warnings"].as_array() {
                            for warning in warnings {
                                if let Some(text) = warning.as_str() {
                                    lines.push(Line::raw(safe_output_text(text)));
                                }
                            }
                        }
                    }
                    lines.push(Line::styled(if r.ready_to_apply(){"Enter reviews application; nothing has been applied yet."}else{"Required context is blocked or review is pending. Adjust retained scope/summary and preview again."},Style::default().fg(Color::Yellow)));
                } else {
                    lines.push(Line::raw("Enter simulates the current summary and retained scope without saving or calling an agent."));
                }
                frame.render_widget(
                    Paragraph::new(lines)
                        .wrap(Wrap { trim: false })
                        .scroll((r.scroll, 0))
                        .block(panel_block("Budget simulation", true)),
                    sections[1],
                );
            }
            Page::History => {
                let parts =
                    Layout::vertical([Constraint::Percentage(35), Constraint::Percentage(65)])
                        .split(sections[1]);
                let count = usize::from(parts[0].height.saturating_sub(2));
                let start = r.version.saturating_sub(count.saturating_sub(1));
                let mut lines = r
                    .history
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(count)
                    .map(|(i, v)| {
                        Line::raw(format!(
                            "{} {} · active={} · {} sources",
                            if i == r.version { "›" } else { " " },
                            short_text(v["id"].as_str().unwrap_or("?"), 22),
                            v["active"],
                            v["source_event_ids"].as_array().map_or(0, Vec::len)
                        ))
                    })
                    .collect::<Vec<_>>();
                if lines.is_empty() {
                    lines.push(Line::raw("No recorded summaries. Enter reloads versions."));
                }
                frame.render_widget(
                    Paragraph::new(lines).block(panel_block(
                        "Versions · Up/down select · Ctrl-D review revocation",
                        true,
                    )),
                    parts[0],
                );
                let text = r
                    .history
                    .get(r.version)
                    .and_then(|v| v["summary"].as_str())
                    .map(safe_output_text)
                    .unwrap_or_default();
                frame.render_widget(
                    Paragraph::new(text)
                        .wrap(Wrap { trim: false })
                        .scroll((r.scroll, 0))
                        .block(panel_block(
                            "Recorded summary · originals remain in Sources",
                            false,
                        )),
                    parts[1],
                );
            }
        }
    }
    let pending = if r.pending.is_some() {
        "Working · "
    } else {
        ""
    };
    let saved = state
        .ui
        .draft_error
        .as_deref()
        .unwrap_or(if state.ui.drafts_persisted {
            "Drafts saved locally"
        } else {
            "Drafts not saved"
        });
    let footer=format!("{pending}{}\nTab / Shift-Tab sections · Ctrl-R refresh scope · Esc close · Ctrl-Q exit\n{saved}",safe_output_text(&r.notice));
    frame.render_widget(
        Paragraph::new(footer)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(Color::Yellow)),
        sections[2],
    );
}
