//! Explicit, local and reversible history compaction. No provider is called here.
use crate::{context_history, helpers::with_store, state::AppState};
use anyhow::{ensure, Context, Result};
use baize_core::{BaizeEvent, ContextCompaction, EventId, TaskSession, TaskSessionId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug, thiserror::Error)]
#[error("Compaction persistence failed: {0:#}")]
pub(crate) struct StorageFailure(anyhow::Error);

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Plan {
        #[serde(default)]
        keep_event_ids: Vec<EventId>,
    },
    Apply {
        plan_id: String,
        #[serde(default)]
        keep_event_ids: Vec<EventId>,
        summary: Option<String>,
        confirm_resolved: bool,
        confirm_summary: bool,
    },
    Preview {
        plan_id: String,
        #[serde(default)]
        keep_event_ids: Vec<EventId>,
        summary: String,
        provider_id: String,
        prompt: String,
    },
    History,
    Source {
        event_id: EventId,
    },
    Revoke {
        compaction_id: EventId,
    },
}

#[derive(Debug, Serialize)]
struct Plan {
    plan_id: String,
    source_event_ids: Vec<EventId>,
    keep_event_ids: Vec<EventId>,
    protected_event_ids: Vec<EventId>,
    sources: Vec<Value>,
    review_turns: Vec<Value>,
    candidate_summary: String,
    candidate_is_excerpt: bool,
    status: &'static str,
    warning: &'static str,
}

/// Completed executions are only candidates; applying explicitly confirms their requests resolved.
fn plan(session: &TaskSession, events: &[BaizeEvent], keep: &[EventId]) -> Result<Plan> {
    ensure!(
        keep.len() <= 64,
        "At most 64 retained source IDs are supported"
    );
    let messages = context_history::messages(events);
    let message_ids = messages
        .iter()
        .map(|m| m.source.event_id.0.as_str())
        .collect::<BTreeSet<_>>();
    let starts = events
        .iter()
        .filter(|e| e.event_type == "session.agent.started")
        .map(|e| &e.id)
        .collect::<Vec<_>>();
    let recent = starts.len().saturating_sub(4);
    let mut candidates = BTreeSet::new();
    let mut group = Vec::new();
    let mut successful = false;
    let mut outcome = "unknown";
    let mut index = 0;
    let mut begun = false;
    let mut review_turns = Vec::new();
    let previews = messages
        .iter()
        .map(|m| {
            (
                m.source.event_id.0.as_str(),
                crate::context::prompt_preview(&m.text)
                    .chars()
                    .take(180)
                    .collect::<String>(),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let flush = |group: &mut Vec<EventId>,
                 success: bool,
                 index: usize,
                 candidates: &mut BTreeSet<String>,
                 review_turns: &mut Vec<Value>,
                 outcome: &str| {
        let retained = group.iter().any(|id| keep.contains(id));
        let eligible = success && index < recent && !group.is_empty();
        if let Some(first) = group.first() {
            review_turns.push(json!({"number":index+1,"source_event_ids":group,"can_retain":eligible,"retained":retained,"protection":if !success {outcome} else if index>=recent {"recent"} else if retained {"retained"} else {"candidate"},"preview":previews.get(first.0.as_str())}));
        }
        if success && index < recent && !group.iter().any(|id| keep.contains(id)) {
            candidates.extend(group.iter().map(|id| id.0.clone()));
        }
        group.clear();
    };
    for event in events {
        if event.event_type == "session.agent.started" {
            if begun {
                flush(
                    &mut group,
                    successful,
                    index,
                    &mut candidates,
                    &mut review_turns,
                    outcome,
                );
                index += 1;
            }
            begun = true;
            successful = false;
            outcome = "unknown";
        }
        if begun && message_ids.contains(event.id.0.as_str()) {
            group.push(event.id.clone());
        }
        match event.event_type.as_str() {
            "session.agent.completed" => {
                successful = event.payload["status"] != "canceled";
                outcome = if successful { "completed" } else { "canceled" };
            }
            "session.agent.failed" => {
                successful = false;
                outcome = if event.payload["active_turn"]["uncertain"] == true {
                    "unknown"
                } else {
                    "failed"
                };
            }
            "session.agent.ignored" => {
                successful = false;
                outcome = "ignored";
            }
            _ => {}
        }
    }
    flush(
        &mut group,
        successful,
        index,
        &mut candidates,
        &mut review_turns,
        outcome,
    );
    ensure!(
        keep.iter()
            .all(|id| messages.iter().any(|m| m.source.event_id == *id)),
        "Retained source ID not found in this session"
    );
    ensure!(
        candidates.len() <= 20_000,
        "Compaction source limit exceeded; use a focused session"
    );
    let previous = session
        .continuity
        .compactions
        .iter()
        .rev()
        .find(|c| c.active);
    let mut summary = previous.map(|c| c.summary.clone()).unwrap_or_default();
    let mut sources = vec![];
    let mut source_ids = vec![];
    let mut protected = vec![];
    let mut excerpt = false;
    for message in messages {
        if !candidates.contains(&message.source.event_id.0) {
            protected.push(message.source.event_id);
            continue;
        }
        let text = crate::context::prompt_preview(&message.text);
        excerpt |= text != message.text;
        let preview = text.chars().take(180).collect::<String>();
        excerpt |= preview != text;
        if !previous.is_some_and(|c| c.source_event_ids.contains(&message.source.event_id)) {
            if summary.chars().count() + preview.chars().count() < 6000 {
                summary.push_str(&format!(
                    "\n{} {}: {}",
                    message.source.role, message.source.event_id.0, preview
                ));
            } else {
                excerpt = true;
            }
        }
        sources.push(json!({"event_id":message.source.event_id,"role":message.source.role,"preview":preview,"characters":text.chars().count()}));
        source_ids.push(message.source.event_id);
    }
    let mut retained = keep.to_vec();
    retained.sort_by(|a, b| a.0.cmp(&b.0));
    retained.dedup();
    ensure!(retained.len() == keep.len(), "Duplicate retained source ID");
    let identity = serde_json::to_vec(&(session, events, &retained))?;
    Ok(Plan {plan_id:format!("{:x}",Sha256::digest(identity)),source_event_ids:source_ids,keep_event_ids:retained,protected_event_ids:protected,sources,review_turns,candidate_summary:summary.trim().into(),candidate_is_excerpt:excerpt,status:if session.continuity.active_turn.is_some(){"blocked"}else if candidates.is_empty(){"empty"}else{"ready"},warning:"Local draft, possibly incomplete. Inspect sources; edit if needed. Apply confirms every covered request is resolved and this summary is sufficient. Keep unfinished requests by source ID. Last four turns, failed/unknown turns and requirements remain original. No model call. Revocation affects future context only."})
}

fn validate_summary(summary: String) -> Result<String> {
    let summary = summary.trim().to_string();
    ensure!(
        !summary.is_empty() && summary.len() <= 24_000,
        "Summary must be 1..24000 bytes"
    );
    ensure!(
        crate::context::prompt_preview(&summary) == summary,
        "Remove sensitive values from the summary before applying"
    );
    Ok(summary)
}

fn install_summary(
    session: &mut TaskSession,
    prepared: &Plan,
    summary: String,
) -> ContextCompaction {
    for previous in &mut session.continuity.compactions {
        previous.active = false;
    }
    // Newly retained originals can precede a receipt's anchor.
    for receipt in session.continuity.checkpoints.values_mut() {
        for id in &receipt.compacted_event_ids {
            if !prepared.source_event_ids.contains(id) && !receipt.pending_event_ids.contains(id) {
                receipt.pending_event_ids.push(id.clone());
            }
        }
    }
    let compact = ContextCompaction {
        id: EventId::new(),
        source_event_ids: prepared.source_event_ids.clone(),
        summary,
        active: true,
    };
    session.continuity.compactions.push(compact.clone());
    compact
}

pub(crate) fn execute(state: &AppState, id: &TaskSessionId, request: Request) -> Result<Value> {
    let (mut session, events) = with_store(state, |store| {
        Ok((
            store.get_task_session(id)?.context("session not found")?,
            store.list_events_for_session(id, Some(i64::MAX as u64), None)?,
        ))
    })
    .map_err(StorageFailure)?;
    let baseline = serde_json::to_vec(&session)?;
    crate::continuity::import_requirements(state, &mut session).map_err(StorageFailure)?;
    let revoking = matches!(&request, Request::Revoke { .. });
    let value = match request {
        Request::Preview {
            plan_id,
            keep_event_ids,
            summary,
            provider_id,
            prompt,
        } => {
            let prepared = plan(&session, &events, &keep_event_ids)?;
            ensure!(
                prepared.plan_id == plan_id,
                "Compaction plan changed; review a fresh plan"
            );
            ensure!(
                prepared.status == "ready",
                "No ready compaction plan; inspect running/unknown execution and protected history"
            );
            let provider = baize_core::ProviderId(provider_id);
            ensure!(state.supports(&provider), "Unsupported target provider");
            let summary = validate_summary(summary)?;
            let (project, routes, handoffs) = with_store(state, |store| {
                let workspace = store
                    .get_workspace(&session.workspace_id)?
                    .context("workspace not found")?;
                let project = store
                    .get_primary_project(&workspace)?
                    .context("project not found")?;
                Ok((
                    project,
                    store.list_route_decisions_for_session(id)?,
                    store.list_handoffs_for_session(id)?,
                ))
            })
            .map_err(StorageFailure)?;
            // Compare compression against the same workspace and dialogue snapshot.
            let workspace_status = baize_workspace::inspect(&project.root).ok();
            let diff_hunks = baize_workspace::diff_hunks(&project.root).unwrap_or_default();
            let profile = crate::context::provider_context_profile(&provider, &state.config);
            let build = |session: &TaskSession| {
                crate::context::build_context_pack(crate::context::ContextPackInput {
                    session,
                    target_provider: &provider,
                    current_prompt: &prompt,
                    profile: &profile,
                    workspace_status: workspace_status.as_ref(),
                    project: &project,
                    events: &events,
                    route_decisions: &routes,
                    handoffs: &handoffs,
                    diff_hunks: &diff_hunks,
                })
            };
            let before = build(&session);
            let mut simulated = session.clone();
            install_summary(&mut simulated, &prepared, summary);
            let after = build(&simulated);
            let stable = with_store(state, |store| {
                Ok(
                    serde_json::to_vec(&store.get_task_session(id)?.context("session not found")?)?
                        == baseline
                        && serde_json::to_vec(&store.list_events_for_session(
                            id,
                            Some(i64::MAX as u64),
                            None,
                        )?)? == serde_json::to_vec(&events)?,
                )
            })
            .map_err(StorageFailure)?;
            ensure!(
                stable,
                "Session or history changed; review again before preview"
            );
            return Ok(read_response(
                &session,
                json!({"plan_id":plan_id,"before":crate::context::summarize_context_pack(&provider,&before),"after":crate::context::summarize_context_pack(&provider,&after),"preview_only":true,"simulated":true}),
            ));
        }
        Request::Plan { keep_event_ids } => {
            return Ok(read_response(
                &session,
                json!({"plan":plan(&session,&events,&keep_event_ids)?,"preview_only":true}),
            ))
        }
        Request::History => {
            return Ok(read_response(
                &session,
                json!({"compactions":session.continuity.compactions,"checkpoints":session.continuity.checkpoints,"preview_only":true}),
            ))
        }
        Request::Source { event_id } => {
            let message = context_history::messages(&events)
                .into_iter()
                .find(|m| m.source.event_id == event_id)
                .context("source not found")?;
            return Ok(read_response(
                &session,
                json!({"source":message.source,"text":crate::context::prompt_preview(&message.text),"preview_only":true}),
            ));
        }
        Request::Apply {
            plan_id,
            keep_event_ids,
            summary,
            confirm_resolved,
            confirm_summary,
        } => {
            ensure!(
                session.continuity.active_turn.is_none(),
                "Execution running or uncertain; inspect and reconcile before compaction"
            );
            let prepared = plan(&session, &events, &keep_event_ids)?;
            ensure!(
                prepared.plan_id == plan_id,
                "Compaction plan changed; review a fresh plan"
            );
            ensure!(
                prepared.status == "ready",
                "No resolved history eligible for compaction"
            );
            ensure!(
                confirm_resolved && confirm_summary,
                "Confirm covered requests resolved and summary reviewed before applying"
            );
            let summary =
                validate_summary(summary.unwrap_or_else(|| prepared.candidate_summary.clone()))?;
            let compact = install_summary(&mut session, &prepared, summary);
            let value = json!({"compaction":compact,"message":"Reviewed history compacted. Original events retained; no raw-delivery receipt advanced. F5 rebuilds target context."});
            value
        }
        Request::Revoke { compaction_id } => {
            ensure!(
                session.continuity.active_turn.is_none(),
                "Execution running or uncertain; inspect and reconcile before revocation"
            );
            let compact = session
                .continuity
                .compactions
                .iter_mut()
                .find(|c| c.id == compaction_id && c.active)
                .context("active compaction not found")?;
            compact.active = false;
            // Preserve confirmed receipts and execution identities. The revocation
            // event invalidates their history anchors until a later native success.
            json!({"revoked_compaction_id":compaction_id,"message":"Compaction revoked for future context. Original history is required again; existing native memory was not erased. No prompt replayed."})
        }
    };
    session.updated_at = chrono::Utc::now();
    let mut event = BaizeEvent::new(
        if revoking {
            "session.context.compaction.revoked"
        } else {
            "session.context.compacted"
        },
        json!({"result":value}),
    );
    event.session_id = Some(id.clone());
    event.workspace_id = Some(session.workspace_id.clone());
    let saved = with_store(state, |store| {
        let latest = store.get_task_session(id)?.context("session not found")?;
        let latest_events = store.list_events_for_session(id, Some(i64::MAX as u64), None)?;
        if serde_json::to_vec(&latest)? != baseline
            || serde_json::to_vec(&latest_events)? != serde_json::to_vec(&events)?
        {
            return Ok(false);
        }
        store.save_session_event(&session, &event)?;
        Ok(true)
    })
    .map_err(StorageFailure)?;
    ensure!(
        saved,
        "Session or history changed; review again before compaction"
    );
    let _ = state.events.send(event);
    Ok(
        json!({"result":value,"session":session,"continuity":session.continuity,"session_status":session.status,"turn_status":"completed","local_command":true,"message":value["message"]}),
    )
}

fn read_response(session: &TaskSession, mut value: Value) -> Value {
    value["continuity"] = json!(session.continuity);
    value["session_status"] = json!(session.status);
    value["session"] = json!(session);
    value["turn_status"] = "completed".into();
    value["local_command"] = true.into();
    value["read_only"] = true.into();
    value
}

pub(crate) fn parse(text: &str) -> Result<Request> {
    if text.split_whitespace().next() == Some("apply-edited") {
        let(header,summary)=text.split_once('\n').context("Usage: /compact apply-edited <plan-id> [keep-source-id ...], newline, reviewed summary")?;
        let mut words = header.split_whitespace().skip(1);
        return Ok(Request::Apply {
            plan_id: words.next().context("Reviewed plan ID required")?.into(),
            keep_event_ids: words.map(|id| EventId(id.into())).collect(),
            summary: Some(summary.into()),
            confirm_resolved: true,
            confirm_summary: true,
        });
    }
    let mut words = text.split_whitespace();
    match words.next().unwrap_or("plan") {
        "plan"=>Ok(Request::Plan {keep_event_ids:words.map(|s|EventId(s.into())).collect()}),
        "apply"=>Ok(Request::Apply {plan_id:words.next().context("Usage: /compact apply <reviewed-plan-id> [keep-source-id ...]")?.into(),keep_event_ids:words.map(|s|EventId(s.into())).collect(),summary:None,confirm_resolved:true,confirm_summary:true}),
        "history" if words.next().is_none()=>Ok(Request::History),
        "source"=>{let event_id=EventId(words.next().context("Source ID required")?.into());ensure!(words.next().is_none(),"Unexpected argument");Ok(Request::Source {event_id})},
        "revoke"=>{let compaction_id=EventId(words.next().context("Compaction ID required")?.into());ensure!(words.next().is_none(),"Unexpected argument");Ok(Request::Revoke {compaction_id})},
        _=>anyhow::bail!("Usage: /compact plan [keep-source-id ...]; apply <plan-id> [keep-source-id ...]; source <event-id>; history; revoke <compaction-id>"),
    }
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
