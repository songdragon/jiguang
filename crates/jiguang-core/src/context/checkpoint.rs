use std::{borrow::Cow, collections::BTreeMap};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    CheckReplay, Context, FILE_VERSION_INSTRUCTIONS, INSTRUCTIONS, ModelRequest, PriorObservation,
    PromptItem, TOOLS_EXHAUSTED_INSTRUCTIONS, VERIFIED_INSTRUCTIONS, present_exchange_result,
    same_batch,
};
use crate::{
    model::ReplayScope,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
};

/// Boundary of the settled tool history represented by a portable checkpoint.
/// The event stream remains the source of the observations and verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub task_revision: u64,
    pub event_cursor: u64,
    pub through_exchange: usize,
    pub native_history_start: usize,
    pub workspace: Snapshot,
    pub reason: CheckpointReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointReason {
    ModelWindow,
    ProviderContextLimit,
}

pub(crate) fn checkpoint_cut(history: &[ToolExchange], previous: usize) -> Option<usize> {
    let active = history.get(previous..)?;
    let latest = active.chunk_by(same_batch).next_back()?.len();
    let removable = active.len() - latest;
    if removable == 0 {
        return None;
    }
    // Move by a meaningful amount, while leaving the latest complete native batch.
    let target = removable.div_ceil(2);
    let mut removed = target;
    while removed < removable && same_batch(&active[removed - 1], &active[removed]) {
        removed += 1;
    }
    Some(previous + removed)
}

impl Context<'_> {
    pub(crate) fn window_request<'a>(
        &'a self,
        scope: ReplayScope<'_>,
        max_output_tokens: u64,
        through: usize,
        native_from: usize,
    ) -> ModelRequest<'a> {
        let instructions = if self.profile.uses_version_id() {
            FILE_VERSION_INSTRUCTIONS
        } else {
            INSTRUCTIONS
        };
        let mut items = vec![
            PromptItem::StableInstructions(instructions),
            PromptItem::TaskProjection(json!({
                "goal": self.task.goal,
                "constraints": self.task.constraints,
                "task_revision": self.task.revision,
                "acceptance_criteria": self.task.acceptance_criteria,
                "project_instructions": self.project_instructions,
                "user_guidance": self.user_input,
                "granted_commands": self.granted_commands,
            })),
        ];
        if let Some(profile) = self.profile.instructions() {
            items.insert(1, PromptItem::StableInstructions(profile));
        }
        if through != 0 {
            items.push(PromptItem::TaskProjection(checkpoint_projection(
                &self.history[..through],
                self.task.revision,
            )));
        }
        self.append_window_history(&mut items, scope, through, native_from);
        if through != 0 {
            let (source, offset) = self.source_history();
            if let Some(view) = super::SourceView::checkpoint(source, offset, through, self.task) {
                items.push(PromptItem::SourceView(view));
            }
            items.push(PromptItem::TaskProjection(json!({
                "current_workspace": self.workspace.fingerprint,
                "changed_paths": self.changed_paths,
                "pending_checks": self.missing_criteria,
                "observed_checks": self.observed_checks,
                "next": "Continue the pending task. Use current source versions and the latest failed check. Read only missing ranges, make the required change and verify it.",
            })));
        }
        if !self.feedback.is_empty() {
            items.push(PromptItem::Feedback(self.feedback.into()));
        }
        if !self.task.acceptance_criteria.is_empty() && self.missing_criteria.is_empty() {
            items.push(PromptItem::Feedback(VERIFIED_INSTRUCTIONS.into()));
        }
        if self.remaining_tool_calls == 0 {
            items.push(PromptItem::Feedback(TOOLS_EXHAUSTED_INSTRUCTIONS.into()));
        }
        self.append_user_input(&mut items);
        ModelRequest {
            items,
            tools: self.tools,
            max_output_tokens,
            allow_tools: self.remaining_tool_calls > 0,
        }
    }

    fn append_window_history<'a>(
        &'a self,
        items: &mut Vec<PromptItem<'a>>,
        scope: ReplayScope<'_>,
        through: usize,
        native_from: usize,
    ) {
        let mut position = through;
        let mut reads = super::source_view::PresentedReads::default();
        for group in self.history[through..].chunk_by(same_batch) {
            let calls: Option<Vec<_>> = group
                .iter()
                .map(|entry| {
                    entry
                        .intent
                        .replay
                        .as_ref()
                        .filter(|call| call.matches(scope))
                        .map(|call| &call.call)
                })
                .collect();
            let mut present = |offset, entry: &'a ToolExchange| {
                let can_reference =
                    entry.may_change_workspace() || entry.result.output.len() <= 16 * 1024;
                let repeat = can_reference.then(|| reads.compact_repeat(entry)).flatten();
                repeat
                    .map(Cow::Owned)
                    .unwrap_or_else(|| self.window_result(entry, position + offset + 1))
            };
            if let Some(calls) = calls.filter(|_| position >= native_from) {
                if let Some(reference) = group[0]
                    .intent
                    .batch_id
                    .as_ref()
                    .and_then(|id| self.assistant_replays.get(id))
                {
                    items.push(PromptItem::AssistantReplay(reference));
                }
                items.extend(calls.iter().map(|call| PromptItem::ToolCall(call)));
                items.extend(
                    group
                        .iter()
                        .zip(calls)
                        .enumerate()
                        .map(|(index, (entry, call))| PromptItem::ToolResult {
                            call_id: &call.call_id,
                            result: present(index, entry),
                        }),
                );
            } else {
                items.extend(group.iter().enumerate().map(|(index, entry)| {
                    PromptItem::Observation(PriorObservation::from_result(
                        entry,
                        present(index, entry),
                    ))
                }));
            }
            position += group.len();
        }
    }

    fn window_result<'a>(
        &self,
        exchange: &'a ToolExchange,
        index: usize,
    ) -> Cow<'a, crate::ports::ToolResult> {
        // Apply the same rendering when a result first appears and on every replay.
        present_exchange_result(
            exchange,
            Some(16 * 1024),
            self.profile,
            index,
            Some(16 * 1024),
            CheckReplay::Full,
        )
    }
}

fn checkpoint_projection(history: &[ToolExchange], revision: u64) -> serde_json::Value {
    let mut edited = BTreeMap::new();
    let mut checks = BTreeMap::new();
    for (index, exchange) in history.iter().enumerate() {
        let version_id = index + 1;
        for change in exchange.confirmed_file_edits() {
            edited.insert(
                &change.path,
                json!({
                    "version_id": version_id, "sha256_at_edit": change.after,
                    "execution_id": exchange.intent.execution_id,
                }),
            );
        }
        if let Some(proof) = exchange.result.verification_evidence.as_deref()
            && proof.task_revision == revision
        {
            checks.insert(
                &proof.criterion_id,
                json!({
                    "exit_code": proof.exit_code, "workspace": proof.before.fingerprint,
                    "execution_id": exchange.intent.execution_id,
                    "status": exchange.result.status,
                    "artifacts": exchange.result.artifacts,
                }),
            );
        }
    }
    let reads = observed_file_ranges(history);
    let failures: Vec<_> = history
        .iter()
        .rev()
        .filter(|entry| {
            matches!(&entry.intent.call, ToolCall::Verify { .. })
                && entry.result.status == ToolStatus::Error
        })
        .take(3)
        .map(|entry| {
            json!({
                "execution_id": entry.intent.execution_id,
                "call": entry.intent.call,
                "diagnostic_tail": diagnostic_tail(&entry.result.output),
            })
        })
        .collect();
    json!({
        "context_checkpoint": {
            "through_exchange": history.len(),
            "edited_paths": edited,
            "previous_checks": checks,
            "recent_failures": failures,
            "observed_file_ranges": reads,
            "guidance": "Historical records describe earlier workspace versions. Use current source, or reread the recorded range if needed. A past check is evidence only for its recorded workspace.",
        }
    })
}

fn observed_file_ranges(history: &[ToolExchange]) -> BTreeMap<&str, serde_json::Value> {
    let mut ranges = BTreeMap::new();
    for (index, exchange) in history.iter().enumerate().rev() {
        if let ToolCall::ReadFile {
            path,
            start_line,
            end_line,
        } = &exchange.intent.call
            && let Some((_, digest)) = exchange.file_version()
        {
            ranges.entry(path.as_str()).or_insert_with(|| {
                json!({
                    "version_id": index + 1, "sha256_at_read": digest,
                    "range": [start_line, end_line],
                })
            });
            if ranges.len() == 32 {
                break;
            }
        }
    }
    ranges
}

fn diagnostic_tail(text: &str) -> &str {
    let mut start = text.len().saturating_sub(1024);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Effect, ToolIntent, ToolResult};

    #[test]
    fn cut_moves_past_an_entire_batch_and_never_drops_the_last_batch() {
        let history: Vec<_> = ["a", "a", "a", "b", "c", "c"]
            .into_iter()
            .enumerate()
            .map(|(index, batch)| ToolExchange {
                intent: ToolIntent {
                    execution_id: index.to_string(),
                    batch_id: Some(batch.into()),
                    call: ToolCall::ReadFile {
                        path: "lib.rs".into(),
                        start_line: None,
                        end_line: None,
                    },
                    effect: Effect::ReadOnly,
                    replay: None,
                },
                result: ToolResult::new(ToolStatus::Ok, "read"),
            })
            .collect();
        assert_eq!(checkpoint_cut(&history, 0), Some(3));
        assert_eq!(checkpoint_cut(&history, 3), Some(4));
        assert_eq!(checkpoint_cut(&history, 4), None);
    }
}
