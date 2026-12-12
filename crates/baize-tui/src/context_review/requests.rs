use super::*;

#[derive(Debug)]
pub(crate) struct ReviewReply {
    workspace: String,
    session: String,
    instance: String,
    sequence: u64,
    operation: Operation,
    draft: ReviewDraft,
    prompt: String,
    result: std::result::Result<Value, String>,
}

pub(in crate::context_review) fn request_body(
    r: &ReviewState,
    operation: &Operation,
) -> Result<Value> {
    let body = match operation {
        Operation::Plan => json!({"action":"plan","keep_event_ids":r.draft.keep}),
        Operation::History => json!({"action":"history"}),
        Operation::Source(id) => json!({"action":"source","event_id":id}),
        Operation::Revoke(id) => json!({"action":"revoke","compaction_id":id}),
        Operation::Apply | Operation::Preview => {
            let plan_id = r.plan["plan_id"]
                .as_str()
                .context("Refresh and review the plan first")?;
            anyhow::ensure!(
                r.plan["status"] == "ready",
                "No ready plan. Review protected history and execution status."
            );
            if *operation == Operation::Apply {
                anyhow::ensure!(
                    r.ready_to_apply(),
                    "Preview changed or blocked; review the target budget again"
                );
            }
            if *operation == Operation::Apply {
                json!({"action":"apply","plan_id":plan_id,"keep_event_ids":r.draft.keep,"summary":r.draft.summary,"confirm_resolved":true,"confirm_summary":true})
            } else {
                json!({"action":"preview","plan_id":plan_id,"keep_event_ids":r.draft.keep,"summary":r.draft.summary,"provider_id":r.draft.provider,"prompt":r.prompt})
            }
        }
    };
    Ok(body)
}

pub(crate) fn poll_pending(state: &mut TuiState, task: &mut Option<UiTask>) {
    if task.is_some() {
        return;
    }
    let Some(r) = state.ui.context_review.as_mut() else {
        return;
    };
    if state.ui.overlay != Some(Overlay::ContextReview) || r.pending.is_some() {
        return;
    }
    let Some(operation) = r.next.take() else {
        return;
    };
    if r.write_unknown && operation.mutating() {
        r.notice = "Previous write result unknown. Read Versions first.".into();
        return;
    }
    let body = match request_body(r, &operation) {
        Ok(v) => v,
        Err(e) => {
            r.notice = e.to_string();
            return;
        }
    };
    r.sequence = r.sequence.wrapping_add(1);
    let mut reply = ReviewReply {
        workspace: r.workspace.clone(),
        session: r.session.clone(),
        instance: r.instance.clone(),
        sequence: r.sequence,
        operation: operation.clone(),
        draft: r.draft.clone(),
        prompt: r.prompt.clone(),
        result: Err("Worker did not return".into()),
    };
    r.pending = Some((r.sequence, operation));
    r.notice = "Loading local context; no provider request.".into();
    state.background_status = Some("Context review".into());
    *task = Some(start_ui_task(move || {
        reply.result = post_json(&format!("/sessions/{}/compaction", reply.session), body)
            .map_err(|e| format!("{e:#}"));
        Ok(UiTaskCompletion::ContextReview(Box::new(reply)))
    }));
}

pub(crate) fn apply_reply(state: &mut TuiState, reply: ReviewReply) {
    let Some(r) = state.ui.context_review.as_mut() else {
        return;
    };
    if r.instance != reply.instance || r.pending.as_ref().map(|(id, _)| *id) != Some(reply.sequence)
    {
        return;
    }
    r.pending = None;
    if state.workspace_id.as_ref() != Some(&reply.workspace)
        || state.session_id.as_ref() != Some(&reply.session)
    {
        r.next = None;
        if reply.operation.mutating() {
            r.write_unknown = true;
            r.plan = Value::Null;
            r.invalidate();
        }
        return;
    }
    let value = match reply.result {
        Ok(v) if v["error"].is_string() => {
            r.notice = v["error"].as_str().unwrap_or("Request rejected").into();
            if matches!(
                reply.operation,
                Operation::Plan | Operation::Preview | Operation::Apply
            ) {
                r.plan = Value::Null;
                r.invalidate();
                r.next = None;
            }
            return;
        }
        Ok(v) => v,
        Err(error) => {
            r.notice = format!("Request failed: {error}. Draft kept.");
            if reply.operation.mutating() {
                r.write_unknown = true;
                r.plan = Value::Null;
                r.invalidate();
                r.next = None;
                r.notice
                    .push_str(" Result unknown; read Versions before another change.");
            }
            return;
        }
    };
    match reply.operation {
        Operation::Plan => {
            if reply.draft.keep != r.draft.keep {
                r.next = Some(Operation::Plan);
                return;
            }
            if !value["plan"]["review_turns"].is_array() {
                r.notice = "Daemon lacks review metadata; restart it before continuing.".into();
                return;
            }
            r.plan = value["plan"].clone();
            r.invalidate();
            if !r.draft.edited {
                r.draft.summary = r.plan["candidate_summary"].as_str().unwrap_or("").into();
                r.cursor = usize::MAX;
            }
            r.selected = r.selected.min(r.turns().len().saturating_sub(1));
            r.notice =
                "Fresh scope loaded. Review full originals; retained turns stay uncompressed."
                    .into();
            if state.ui.context_review_drafts.contains_key(&r.session) {
                state
                    .ui
                    .context_review_drafts
                    .insert(r.session.clone(), r.draft.clone());
            }
        }
        Operation::Preview => {
            if reply.draft != r.draft
                || reply.prompt != r.prompt
                || value["plan_id"] != r.plan["plan_id"]
            {
                r.notice = "Ignored an outdated budget preview; review again.".into();
                return;
            }
            r.preview = Some(Preview {
                draft: reply.draft,
                plan_id: r.plan["plan_id"].as_str().unwrap_or("").into(),
                prompt: reply.prompt,
                value,
            });
            r.notice="Simulation only; estimates exclude native session usage and image tokens. Enter reviews application if unblocked.".into();
        }
        Operation::Source(id) => {
            if r.selected_source().as_ref() == Some(&id) {
                r.source = Some(value);
                r.scroll = 0;
                r.notice="Full original (sensitive lines redacted). Left/right selects the next message in this turn.".into();
            }
        }
        Operation::History => {
            r.history = value["compactions"].as_array().cloned().unwrap_or_default();
            r.history.reverse();
            r.version = r.version.min(r.history.len().saturating_sub(1));
            r.write_unknown = false;
            r.notice="Recorded versions loaded. Revocation changes future context and cannot erase native memory.".into();
        }
        Operation::Apply | Operation::Revoke(_) => {
            r.plan = Value::Null;
            r.invalidate();
            r.confirm = None;
            r.page = Page::History;
            r.next = Some(Operation::History);
            r.source = None;
            r.notice = value["message"]
                .as_str()
                .unwrap_or("Change recorded")
                .into();
            if let Some(index) = state.providers.iter().position(|p| p == &r.draft.provider) {
                state.selected_provider_index = index;
            }
            r.draft.edited = false;
            r.draft.summary.clear();
            if r.draft.keep.is_empty() {
                state.ui.context_review_drafts.remove(&r.session);
            } else {
                state
                    .ui
                    .context_review_drafts
                    .insert(r.session.clone(), r.draft.clone());
            }
        }
    }
}

#[cfg(test)]
pub(super) fn fake_reply(
    state: &mut TuiState,
    operation: Operation,
    result: std::result::Result<Value, String>,
) -> ReviewReply {
    let r = state.ui.context_review.as_mut().unwrap();
    r.sequence += 1;
    r.pending = Some((r.sequence, operation.clone()));
    ReviewReply {
        workspace: r.workspace.clone(),
        session: r.session.clone(),
        instance: r.instance.clone(),
        sequence: r.sequence,
        operation,
        draft: r.draft.clone(),
        prompt: r.prompt.clone(),
        result,
    }
}
