//! Session-bound, local context review. All business operations stay in the daemon.
use super::*;
use serde::{Deserialize, Serialize};
mod requests;
mod view;
pub(super) use requests::{apply_reply, poll_pending, ReviewReply};
pub(super) use view::render;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ReviewDraft {
    pub summary: String,
    pub keep: Vec<String>,
    pub provider: String,
    pub edited: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Sources,
    Summary,
    Budget,
    History,
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    Plan,
    Source(String),
    Preview,
    History,
    Apply,
    Revoke(String),
}
impl Operation {
    fn mutating(&self) -> bool {
        matches!(self, Self::Apply | Self::Revoke(_))
    }
}
#[derive(Debug, Clone)]
struct Preview {
    draft: ReviewDraft,
    plan_id: String,
    prompt: String,
    value: Value,
}
#[derive(Debug, Clone)]
struct Confirmation {
    revoke: Option<String>,
    selected: usize,
    checks: [bool; 2],
}

#[derive(Debug, Clone)]
pub(super) struct ReviewState {
    workspace: String,
    session: String,
    instance: String,
    draft: ReviewDraft,
    prompt: String,
    page: Page,
    plan: Value,
    preview: Option<Preview>,
    source: Option<Value>,
    selected: usize,
    item: usize,
    history: Vec<Value>,
    version: usize,
    scroll: u16,
    cursor: usize,
    select_all: bool,
    confirm: Option<Confirmation>,
    sequence: u64,
    pending: Option<(u64, Operation)>,
    next: Option<Operation>,
    write_unknown: bool,
    notice: String,
}

impl ReviewState {
    pub(super) fn scroll_by_mouse(&mut self, kind: MouseEventKind) {
        match kind {
            MouseEventKind::ScrollUp => self.scroll = self.scroll.saturating_sub(3),
            MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_add(3),
            _ => {}
        }
    }
    fn invalidate(&mut self) {
        self.preview = None;
        self.confirm = None;
    }
    fn turns(&self) -> &[Value] {
        self.plan["review_turns"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn selected_source(&self) -> Option<String> {
        self.turns().get(self.selected)?["source_event_ids"]
            .as_array()?
            .get(self.item)?
            .as_str()
            .map(str::to_string)
    }
    fn preview_current(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| {
            p.draft == self.draft
                && p.plan_id == self.plan["plan_id"].as_str().unwrap_or("")
                && p.prompt == self.prompt
        })
    }
    fn ready_to_apply(&self) -> bool {
        self.preview_current()
            && self.plan["status"] == "ready"
            && self
                .preview
                .as_ref()
                .is_some_and(|p| p.value["after"]["blocked"] == false)
            && !self.write_unknown
            && self.pending.is_none()
            && self.next.is_none()
    }
}

pub(super) fn open(state: &mut TuiState, task: &mut Option<UiTask>) {
    if state
        .runtime_policy
        .as_ref()
        .is_none_or(|p| p.native_control["context_workbench"].as_u64().unwrap_or(0) < 1)
    {
        state.ui.notice =
            Some("Restart daemon with context workbench support; no operation submitted".into());
        return;
    }
    let (Some(session), Some(workspace)) = (state.session_id.clone(), state.workspace_id.clone())
    else {
        state.ui.notice = Some("Start or open a session first".into());
        return;
    };
    let prompt = if state.input.trim().is_empty() {
        "<context preview request>".into()
    } else {
        state.input.clone()
    };
    if state
        .ui
        .context_review
        .as_ref()
        .is_none_or(|r| r.session != session || r.workspace != workspace)
    {
        let draft = state
            .ui
            .context_review_drafts
            .get(&session)
            .cloned()
            .unwrap_or_else(|| ReviewDraft {
                provider: state.selected_provider().into(),
                ..Default::default()
            });
        state.ui.context_review = Some(ReviewState {workspace,session,instance:uuid::Uuid::new_v4().to_string(),draft,prompt:prompt.clone(),page:Page::Sources,plan:Value::Null,preview:None,source:None,selected:0,item:0,history:vec![],version:0,scroll:0,cursor:usize::MAX,select_all:false,confirm:None,sequence:0,pending:None,next:Some(Operation::Plan),write_unknown:false,notice:"Local review; drafts are separate from the composer. Review restored text against fresh sources.".into()});
    }
    if let Some(review) = state.ui.context_review.as_mut() {
        if review.prompt != prompt {
            review.prompt = prompt;
            review.invalidate();
        }
        if review.pending.is_none() {
            review.next = Some(if review.write_unknown || review.page == Page::History {
                review.page = Page::History;
                Operation::History
            } else {
                Operation::Plan
            });
            review.invalidate();
        }
    }
    state.ui.overlay = Some(Overlay::ContextReview);
    poll_pending(state, task);
}

pub(super) fn worker_failed(state: &mut TuiState, message: &str) {
    if let Some(r) = state.ui.context_review.as_mut() {
        if let Some((_, op)) = r.pending.take() {
            r.notice = format!("Context worker failed: {message}. Draft kept. Read Versions before repeating a change.");
            if op.mutating() {
                r.write_unknown = true;
                r.plan = Value::Null;
                r.invalidate();
            }
            r.next = None;
        }
    }
}

fn save_draft(state: &mut TuiState) {
    if let Some(r) = &state.ui.context_review {
        state
            .ui
            .context_review_drafts
            .insert(r.session.clone(), r.draft.clone());
    }
}

pub(super) fn paste(state: &mut TuiState, text: &str) {
    if let Some(r) = state.ui.context_review.as_mut() {
        if state.ui.terminal_size.0 < 64 || state.ui.terminal_size.1 < 20 {
            r.notice = "Resize before editing; pasted text was not inserted.".into();
            return;
        }
        if r.page != Page::Summary
            || r.confirm.is_some()
            || r.pending.as_ref().is_some_and(|(_, op)| op.mutating())
        {
            return;
        }
        let old = (r.draft.summary.clone(), r.cursor, r.select_all);
        if r.select_all {
            r.draft.summary.clear();
            r.cursor = 0;
        }
        editor::insert_at(&mut r.draft.summary, &mut r.cursor, text);
        if r.draft.summary.len() > 24_000 {
            (r.draft.summary, r.cursor, r.select_all) = old;
            r.notice = "Summary limit: 24000 bytes. Draft kept.".into();
            return;
        }
        r.draft.edited = true;
        r.select_all = false;
        r.invalidate();
    }
    save_draft(state);
}

pub(super) fn handle_key(state: &mut TuiState, key: KeyEvent, task: &mut Option<UiTask>) {
    let Some(mut r) = state.ui.context_review.take() else {
        state.ui.overlay = None;
        return;
    };
    let mut changed = false;
    if key.code == KeyCode::Esc {
        if r.confirm.take().is_none() {
            state.ui.overlay = None;
        }
    } else if r.pending.as_ref().is_some_and(|(_, op)| op.mutating()) {
        r.notice = "Operation in progress; no repeated submission. Esc keeps this draft.".into();
    } else if state.ui.terminal_size.0 < 64 || state.ui.terminal_size.1 < 20 {
        r.notice = "Resize to at least 64 x 20 to review or confirm. Esc keeps drafts.".into();
    } else if let Some(confirm) = r.confirm.as_mut() {
        match key.code {
            KeyCode::Up => confirm.selected = 0,
            KeyCode::Down => confirm.selected = usize::from(confirm.revoke.is_none()),
            KeyCode::Char(' ') => {
                confirm.checks[confirm.selected] = !confirm.checks[confirm.selected]
            }
            KeyCode::Enter
                if confirm.checks[0] && (confirm.revoke.is_some() || confirm.checks[1]) =>
            {
                if r.write_unknown || r.pending.is_some() {
                    r.notice = "Read Versions and refresh before another change".into();
                } else if let Some(id) = confirm.revoke.clone() {
                    r.next = Some(Operation::Revoke(id));
                    r.confirm = None;
                } else if r.ready_to_apply() {
                    r.next = Some(Operation::Apply);
                    r.confirm = None;
                }
            }
            _ => {}
        }
    } else if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('r') {
        r.invalidate();
        r.next = Some(Operation::Plan);
        r.source = None;
    } else if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        r.page = match (r.page, key.code == KeyCode::BackTab) {
            (Page::Sources, false) | (Page::Budget, true) => Page::Summary,
            (Page::Summary, false) | (Page::History, true) => Page::Budget,
            (Page::Budget, false) | (Page::Sources, true) => Page::History,
            _ => Page::Sources,
        };
        r.scroll = 0;
        if r.page == Page::History {
            r.next = Some(Operation::History);
        }
    } else if key.code == KeyCode::PageUp {
        r.scroll = r.scroll.saturating_sub(8);
    } else if key.code == KeyCode::PageDown {
        r.scroll = r.scroll.saturating_add(8);
    } else {
        match r.page {
            Page::Summary => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('a') {
                    r.select_all = true;
                    r.notice="Summary selected; typing or pasting replaces it. Composer stays unchanged.".into();
                    state.ui.context_review = Some(r);
                    return;
                }
                let old = (r.draft.summary.clone(), r.cursor, r.select_all);
                let replaces_selection = match key.code {
                    KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => true,
                    KeyCode::Char(_) => !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
                    KeyCode::Enter | KeyCode::Backspace | KeyCode::Delete => true,
                    _ => false,
                };
                if r.select_all && replaces_selection {
                    r.draft.summary.clear();
                    r.cursor = 0;
                }
                let key = if key.code == KeyCode::Enter
                    || (key.modifiers.contains(KeyModifiers::CONTROL)
                        && key.code == KeyCode::Char('j'))
                {
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)
                } else {
                    key
                };
                let handled = editor::edit_text(&mut r.draft.summary, &mut r.cursor, key);
                if r.draft.summary.len() > 24_000 {
                    (r.draft.summary, r.cursor, r.select_all) = old;
                    r.notice = "Summary limit: 24000 bytes. Draft kept.".into();
                } else if r.draft.summary != old.0 {
                    r.select_all = false;
                    r.draft.edited = true;
                    r.invalidate();
                    changed = true;
                } else if handled {
                    r.select_all = false;
                }
            }
            Page::Sources => match key.code {
                KeyCode::Up | KeyCode::Down => {
                    r.selected = if key.code == KeyCode::Up {
                        r.selected.saturating_sub(1)
                    } else {
                        (r.selected + 1).min(r.turns().len().saturating_sub(1))
                    };
                    r.item = 0;
                    r.source = None;
                    r.scroll = 0;
                }
                KeyCode::Left | KeyCode::Right => {
                    let len = r
                        .turns()
                        .get(r.selected)
                        .and_then(|t| t["source_event_ids"].as_array())
                        .map_or(0, Vec::len);
                    r.item = if key.code == KeyCode::Left {
                        r.item.saturating_sub(1)
                    } else {
                        (r.item + 1).min(len.saturating_sub(1))
                    };
                    r.source = None;
                    r.scroll = 0;
                    if let Some(id) = r.selected_source() {
                        r.next = Some(Operation::Source(id));
                    }
                }
                KeyCode::Enter => {
                    if let Some(id) = r.selected_source() {
                        r.next = Some(Operation::Source(id));
                    }
                }
                KeyCode::Char(' ') => {
                    let turn = r.turns().get(r.selected).cloned().unwrap_or(Value::Null);
                    if turn["can_retain"] != true {
                        r.notice =
                            "Recent, failed and unknown turns are protected originals.".into();
                    } else if let Some(ids) = turn["source_event_ids"].as_array() {
                        if ids.iter().any(|id| {
                            id.as_str()
                                .is_some_and(|s| r.draft.keep.iter().any(|k| k == s))
                        }) {
                            r.draft
                                .keep
                                .retain(|k| !ids.iter().any(|id| id.as_str() == Some(k)));
                            changed = true;
                        } else if r.draft.keep.len() < 64 {
                            if let Some(id) = ids.first().and_then(Value::as_str) {
                                r.draft.keep.push(id.into());
                                changed = true;
                            }
                        } else {
                            r.notice = "At most 64 explicitly retained turns are supported.".into();
                        }
                        if changed {
                            r.invalidate();
                            r.next = Some(Operation::Plan);
                        }
                    }
                }
                _ => {}
            },
            Page::Budget => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('p') {
                    if !state.providers.is_empty() {
                        let index = state
                            .providers
                            .iter()
                            .position(|p| p == &r.draft.provider)
                            .unwrap_or(0);
                        r.draft.provider =
                            state.providers[(index + 1) % state.providers.len()].clone();
                        r.invalidate();
                        changed = true;
                    }
                } else if key.code == KeyCode::Enter {
                    if r.ready_to_apply() {
                        r.confirm = Some(Confirmation {
                            revoke: None,
                            selected: 0,
                            checks: [false; 2],
                        });
                    } else if r.write_unknown {
                        r.notice =
                            "Previous change result unknown. Read Versions before continuing."
                                .into();
                    } else {
                        r.next = Some(Operation::Preview);
                    }
                }
            }
            Page::History => match key.code {
                KeyCode::Up => {
                    r.version = r.version.saturating_sub(1);
                    r.scroll = 0;
                }
                KeyCode::Down => {
                    r.version = (r.version + 1).min(r.history.len().saturating_sub(1));
                    r.scroll = 0;
                }
                KeyCode::Enter => r.next = Some(Operation::History),
                KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if r.write_unknown {
                        r.notice = "Read Versions before another change.".into();
                    } else if let Some(entry) =
                        r.history.get(r.version).filter(|v| v["active"] == true)
                    {
                        if let Some(id) = entry["id"].as_str() {
                            r.confirm = Some(Confirmation {
                                revoke: Some(id.into()),
                                selected: 0,
                                checks: [false; 2],
                            });
                        }
                    } else {
                        r.notice = "Only the active summary can be revoked.".into();
                    }
                }
                _ => {}
            },
        }
    }
    state.ui.context_review = Some(r);
    if changed {
        save_draft(state);
    }
    poll_pending(state, task);
}

#[cfg(test)]
#[path = "context_review/tests.rs"]
mod tests;
