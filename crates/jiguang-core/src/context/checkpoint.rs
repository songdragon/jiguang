use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    CheckReplay, Context, HISTORICAL_BASELINE_INSTRUCTIONS, ModelRequest, PriorObservation,
    PromptItem, TOOLS_EXHAUSTED_INSTRUCTIONS, VERIFIED_INSTRUCTIONS, base_instructions_for,
    present_exchange_result, same_batch,
};
use crate::{
    completion,
    model::ReplayScope,
    ports::{
        Effect, FileReadPage, Snapshot, ToolCall, ToolExchange, ToolStatus, VerificationEvidence,
    },
    task::Task,
};

pub(crate) const WINDOW_TOOL_PREVIEW_BYTES: usize = 16 * 1024;
pub(crate) const CHECKPOINT_SOURCE_BYTES: usize = 24 * 1024;
pub(crate) const TIGHT_CHECKPOINT_SOURCE_BYTES: usize = 8 * 1024;
const CHECKPOINT_BEHAVIOR_CHECKS: usize = 12;

/// Boundary of the settled tool history represented by a portable checkpoint.
/// The event stream remains the source of the observations and verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub task_revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_documents: Vec<String>,
    pub event_cursor: u64,
    /// Earlier exchanges are summarized into the checkpoint.
    pub through_exchange: usize,
    /// Native call/result replay can resume here. Retained exchanges before
    /// this boundary are sent as portable observations.
    pub native_history_start: usize,
    pub workspace: Snapshot,
    pub reason: CheckpointReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointReason {
    ModelWindow,
    SoftModelWindow,
    ProviderContextLimit,
    TaskTokenBudget,
    TaskContinuationBudget,
    DeliveryFocus,
}

pub(crate) fn checkpoint_cut(history: &[ToolExchange], previous: usize) -> Option<usize> {
    let active = history.get(previous..)?;
    let latest = active.chunk_by(same_batch).next_back()?.len();
    let removable = active.len() - latest;
    if removable == 0 {
        return None;
    }
    // Move by a meaningful amount, while leaving the latest complete batch.
    let target = removable.div_ceil(2);
    let mut removed = target;
    while removed < removable && same_batch(&active[removed - 1], &active[removed]) {
        removed += 1;
    }
    Some(previous + removed)
}

/// Only successful, versioned file reads have enough portable evidence to archive
/// the entire last batch. Other batches still need a live tail.
pub(crate) fn final_file_read_batch(history: &[ToolExchange]) -> Option<&[ToolExchange]> {
    let batch = history.chunk_by(same_batch).next_back()?;
    (batch.len() > 1
        && batch.iter().all(|exchange| {
            exchange.intent.effect == Effect::ReadOnly
                && matches!(exchange.intent.call, ToolCall::ReadFile { .. })
                && exchange.file_version().is_some()
        }))
    .then_some(batch)
}

impl Context<'_> {
    pub(crate) fn window_request<'a>(
        &'a self,
        scope: ReplayScope<'_>,
        max_output_tokens: u64,
        through: usize,
        native_from: usize,
        source_bytes: usize,
    ) -> ModelRequest<'a> {
        // A fully archived read batch remains portable after new batches arrive.
        let final_reads = (through > 0 && through == native_from)
            .then(|| final_file_read_batch(&self.history[..through]))
            .flatten();
        let mut items = self.window_instructions();
        if through != 0 {
            let mut projection =
                checkpoint_projection(&self.history[..through], self.task, self.workspace);
            let portable_through = native_from.max(through).min(self.history.len());
            if portable_through > through {
                projection["context_checkpoint"]["observed_file_ranges"] =
                    json!(observed_file_ranges(&self.history[..portable_through]));
            }
            // After a native reset the remaining old pages are portable observations.
            // Their original pagination still takes precedence over a bounded look-back.
            let artifact_pages = archived_artifact_pages(self.history, portable_through);
            if !artifact_pages.is_empty() {
                projection["context_checkpoint"]["artifact_read_pages"] = json!(artifact_pages);
                projection["context_checkpoint"]["artifact_read_guidance"] = json!(
                    "Continue a log from its checkpoint next_start_line. A bounded lookup can have its own earlier continuation line."
                );
            }
            if let Some(batch) = final_reads {
                projection["context_checkpoint"]["archived_read_receipts"] =
                    archived_read_receipts(batch, through);
            }
            items.push(PromptItem::TaskProjection(projection));
        }
        self.append_window_history(&mut items, scope, through, native_from);
        if through != 0 && source_bytes != 0 {
            let (source, offset) = self.source_history();
            if let Some(view) = super::SourceView::checkpoint(
                source,
                offset,
                through,
                self.task,
                self.profile,
                source_bytes,
                final_reads.is_none(),
            ) {
                items.push(PromptItem::SourceView(view));
            }
        }
        if self.profile == crate::profile::ProfileId::Adaptive && (through != 0 || native_from != 0)
        {
            let (source, offset) = self.source_history();
            let presented = presented_in_window(&items, source, offset);
            if let Some(active) = super::SourceView::active_checkpoint(
                source,
                offset,
                self.task,
                self.solution_edits_pending,
                &presented,
            ) {
                items.push(PromptItem::SourceView(active));
            }
        }
        self.complete_window(items, max_output_tokens, through != 0)
    }

    fn window_instructions(&self) -> Vec<PromptItem<'_>> {
        let instructions = base_instructions_for(self.profile);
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
        items
    }

    fn complete_window<'a>(
        &'a self,
        mut items: Vec<PromptItem<'a>>,
        max_output_tokens: u64,
        archived: bool,
    ) -> ModelRequest<'a> {
        if archived
            || !self.observed_checks.is_empty()
            || !self.historical_baseline_failures.is_empty()
        {
            let mut current = json!({
                "current_workspace": self.workspace.fingerprint,
                "changed_paths": self.changed_paths,
                "pending_checks": self.missing_criteria,
                "observed_checks": self.observed_checks,
                "next": "Use current source versions and check results. Read only missing ranges, make any remaining required change, and verify it.",
            });
            if !self.historical_baseline_failures.is_empty() {
                current["historical_baseline_failures"] = json!(self.historical_baseline_failures);
                current["historical_baseline_guidance"] = json!(HISTORICAL_BASELINE_INSTRUCTIONS);
            }
            items.push(PromptItem::TaskProjection(current));
        }
        if !self.feedback.is_empty() {
            items.push(PromptItem::Feedback(self.feedback.into()));
        }
        if self.can_use_completion_only() {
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

    /// Generate a portable request for the active action from the immutable ledger.
    /// Recent observations can be included beside the source; all old native
    /// payloads and workspace-wide discovery indexes stay on the ledger.
    pub(crate) fn delivery_window_request(
        &self,
        max_output_tokens: u64,
        source_bytes: usize,
        recent: Option<(ReplayScope<'_>, usize)>,
    ) -> ModelRequest<'_> {
        let mut items = self.window_instructions();
        let has_recent_tail = recent.is_some_and(|(scope, native_from)| {
            let Some(start) = self.recent_native_tail(scope, native_from) else {
                return false;
            };
            self.append_window_history(&mut items, scope, start, native_from);
            true
        });
        let (source, offset) = self.source_history();
        if let Some(view) = super::SourceView::delivery_checkpoint(
            source,
            offset,
            self.task,
            self.solution_edits_pending,
            source_bytes,
            presented_in_window(&items, source, offset),
        ) {
            items.push(PromptItem::SourceView(view));
        }
        let snapshot = self.workspace;
        let last_failure = latest_action_failure(source, snapshot);
        let recent: Vec<_> = source
            .chunk_by(same_batch)
            .next_back()
            .into_iter()
            .flatten()
            .rev()
            .filter(|entry| {
                !matches!(
                    entry.intent.call,
                    ToolCall::ReadFile { .. } | ToolCall::RejectedCall { .. }
                )
            })
            .filter(|entry| last_failure.is_none_or(|failure| !std::ptr::eq(failure, *entry)))
            .take(if recent.is_some() && !has_recent_tail {
                3
            } else {
                0
            })
            .map(delivery_receipt)
            .collect();
        items.push(PromptItem::TaskProjection(json!({
            "delivery_checkpoint": {
                "latest_failure": last_failure.map(failure_receipt),
                "recent": recent,
                "guidance": "Use the current source and check evidence to make the next verifiable change. Archived observations can be retrieved when a specific missing fact changes the edit. Source snippets show complete numbered lines with their original version."
            }
        })));
        self.complete_window(items, max_output_tokens, true)
    }

    pub(crate) fn recent_native_tail(
        &self,
        scope: ReplayScope<'_>,
        native_from: usize,
    ) -> Option<usize> {
        let batch = self.history.chunk_by(same_batch).next_back()?;
        let start = self.history.len() - batch.len();
        (start >= native_from
            && batch.iter().all(|entry| {
                entry
                    .intent
                    .replay
                    .as_ref()
                    .is_some_and(|replay| replay.matches(scope))
            }))
        .then_some(start)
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
                let can_reference = entry.may_change_workspace()
                    || entry.result.output.len() <= WINDOW_TOOL_PREVIEW_BYTES;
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
                            exchange: Some(entry),
                        }),
                );
            } else {
                items.extend(group.iter().enumerate().map(|(index, entry)| {
                    PromptItem::Observation(PriorObservation::from_result(
                        entry,
                        if self.profile == crate::profile::ProfileId::Adaptive
                            && index + position < native_from
                            && position + group.len() < self.history.len()
                            && let Some(result) = portable_observation(entry)
                        {
                            Cow::Owned(result)
                        } else {
                            present(index, entry)
                        },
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
            Some(WINDOW_TOOL_PREVIEW_BYTES),
            self.profile,
            index,
            Some(WINDOW_TOOL_PREVIEW_BYTES),
            CheckReplay::Full,
        )
    }
}

fn presented_in_window(
    items: &[PromptItem<'_>],
    source: &[ToolExchange],
    offset: usize,
) -> super::PresentedReads {
    let mut presented = super::PresentedReads::default();
    for item in items {
        match item {
            PromptItem::Observation(observation) => {
                presented.record_receipt(observation.exchange, &observation.result);
            }
            PromptItem::ToolResult {
                exchange: Some(entry),
                result,
                ..
            } => {
                presented.record_receipt(entry, result);
            }
            PromptItem::SourceView(view) => presented.record_view(view, source, offset),
            _ => {}
        }
    }
    presented
}

fn portable_observation(entry: &ToolExchange) -> Option<crate::ports::ToolResult> {
    const PREVIEW_BYTES: usize = 2048;
    if entry.result.status != ToolStatus::Ok
        || entry.result.output.len() <= PREVIEW_BYTES
        || !matches!(
            entry.intent.call,
            ToolCall::Search { .. } | ToolCall::ListFiles { .. } | ToolCall::RunCommand { .. }
        )
    {
        return None;
    }
    let mut result = entry.result.clone();
    result.output = format!(
        "{}\n[Earlier output shortened. Receipt {}.]",
        first_bytes(&result.output, PREVIEW_BYTES),
        entry.intent.execution_id,
    );
    Some(result)
}

fn latest_action_failure<'a>(
    history: &'a [ToolExchange],
    workspace: &Snapshot,
) -> Option<&'a ToolExchange> {
    history
        .iter()
        .rev()
        .take_while(|entry| entry.confirmed_file_edits().is_empty())
        .find(|entry| {
            entry.result.status == ToolStatus::Error
                && matches!(
                    entry.intent.call,
                    ToolCall::Verify { .. }
                        | ToolCall::VerifyCommand { .. }
                        | ToolCall::RunCommand { .. }
                        | ToolCall::ApplyPatch { .. }
                        | ToolCall::WriteFile { .. }
                )
                && entry
                    .result
                    .verification_evidence
                    .as_ref()
                    .is_none_or(|proof| {
                        &proof.before == workspace && proof.after.as_ref() == Some(workspace)
                    })
        })
}

fn failure_receipt(entry: &ToolExchange) -> serde_json::Value {
    let diagnostic = command_diagnostic(&entry.result.output);
    let mut result = delivery_receipt(entry);
    result["diagnostic"] = json!(first_bytes(diagnostic, 2048));
    result
}

fn delivery_receipt(entry: &ToolExchange) -> serde_json::Value {
    let heading = entry.result.output.lines().next().unwrap_or_default();
    json!({
        "tool": entry.intent.call.wire_name(),
        "receipt": entry.intent.execution_id,
        "status": entry.result.status,
        "observation": first_bytes(heading, 192),
        "artifacts": entry.result.artifacts.iter().take(2).map(|artifact| &artifact.id).collect::<Vec<_>>(),
    })
}

fn first_bytes(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn archived_read_receipts(batch: &[ToolExchange], through: usize) -> serde_json::Value {
    let receipts: Vec<_> = batch
        .iter()
        .enumerate()
        .filter_map(|(index, exchange)| {
            let ToolCall::ReadFile {
                start_line,
                end_line,
                ..
            } = &exchange.intent.call
            else {
                return None;
            };
            let (path, digest) = exchange.file_version()?;
            Some(json!({
                "path": path,
                "read_execution_id": exchange.intent.execution_id,
                "version_id": through - batch.len() + index + 1,
                "sha256_at_read": digest,
                "range": [start_line, end_line],
                "original_file_read_page": exchange.result.file_read_page,
            }))
        })
        .collect();
    json!(receipts)
}

fn checkpoint_projection(
    history: &[ToolExchange],
    task: &Task,
    workspace: &Snapshot,
) -> serde_json::Value {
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
        if let Some((id, observation)) = archived_check(task, workspace, exchange) {
            checks.insert(id, observation);
        }
    }
    let reads = observed_file_ranges(history);
    let failures: Vec<_> = history
        .iter()
        .rev()
        .filter(|entry| {
            matches!(
                &entry.intent.call,
                ToolCall::Verify { .. }
                    | ToolCall::VerifyCommand { .. }
                    | ToolCall::RunCommand { .. }
            ) && entry.result.status == ToolStatus::Error
        })
        .take(3)
        .map(|entry| {
            json!({
                "execution_id": entry.intent.execution_id,
                "call": entry.intent.call,
                "diagnostic_tail": command_diagnostic(&entry.result.output),
                "artifacts": entry.result.artifacts,
            })
        })
        .collect();
    let mut checkpoint = json!({
        "context_checkpoint": {
            "through_exchange": history.len(),
            "edited_paths": edited,
            "previous_checks": checks,
            "recent_failures": failures,
            "observed_file_ranges": reads,
            "guidance": "Historical records describe earlier workspace versions. Use current source, or reread the recorded range if needed. A past check is evidence only for its recorded workspace.",
        }
    });
    let behavior = archived_behavior_checks(history, task);
    if !behavior.is_empty() {
        checkpoint["context_checkpoint"]["previous_behavior_checks"] = json!(behavior);
    }
    checkpoint
}

fn archived_check<'a>(
    task: &Task,
    workspace: &Snapshot,
    exchange: &'a ToolExchange,
) -> Option<(&'a str, serde_json::Value)> {
    let ToolCall::Verify { criterion_id } = &exchange.intent.call else {
        return None;
    };
    if !can_archive_check(task, exchange) {
        return None;
    }
    let proof = exchange.result.verification_evidence.as_deref();
    let mut record = archived_check_record(exchange, proof);
    if let Some(check) = task.criterion(criterion_id)
        && (proof
            .and_then(|evidence| evidence.exit_code)
            .unwrap_or_default()
            == 0
            || check.cargo_test_name().is_some())
    {
        // Current acceptance uses the full history, including changes after this checkpoint.
        let observed_workspace = proof.map_or(workspace, |evidence| &evidence.before);
        if let Err(reason) =
            completion::assess_receipt(check, task.revision, exchange, observed_workspace, false)
        {
            record["acceptance_gap"] = json!(reason);
            record["untrusted_log_tail"] = json!(diagnostic_tail(&exchange.result.output));
        }
    }
    Some((criterion_id, record))
}

fn archived_behavior_checks(history: &[ToolExchange], task: &Task) -> Vec<serde_json::Value> {
    let mut commands = HashSet::new();
    history
        .iter()
        .rev()
        .filter_map(|exchange| {
            let ToolCall::VerifyCommand { argv } = &exchange.intent.call else {
                return None;
            };
            if !can_archive_check(task, exchange) || !commands.insert(argv.as_slice()) {
                return None;
            }
            let proof = exchange.result.verification_evidence.as_deref();
            let bound = proof.filter(|evidence| &evidence.argv == argv);
            let mut record = archived_check_record(exchange, bound);
            record["argv"] = json!(argv);
            record["workspace_after"] = json!(
                bound
                    .and_then(|evidence| evidence.after.as_ref())
                    .map(|workspace| &workspace.fingerprint)
            );
            if proof.is_some() && bound.is_none() {
                record["status"] = json!(ToolStatus::Uncertain);
                record["proof_matches_argv"] = json!(false);
            }
            if exchange.result.status != ToolStatus::Ok {
                record["untrusted_log_tail"] = json!(diagnostic_tail(&exchange.result.output));
            }
            Some(record)
        })
        .take(CHECKPOINT_BEHAVIOR_CHECKS)
        .collect()
}

fn can_archive_check(task: &Task, exchange: &ToolExchange) -> bool {
    exchange.result.status != ToolStatus::Skipped
        && exchange
            .result
            .verification_evidence
            .as_deref()
            .is_none_or(|proof| proof.task_revision == task.revision)
}

fn archived_check_record(
    exchange: &ToolExchange,
    proof: Option<&VerificationEvidence>,
) -> serde_json::Value {
    let mut record = json!({
        "exit_code": proof.and_then(|evidence| evidence.exit_code),
        "workspace": proof.map(|evidence| &evidence.before.fingerprint),
        "execution_id": exchange.intent.execution_id,
        "status": exchange.result.status,
        "artifacts": exchange.result.artifacts,
    });
    if let Some(evidence) = proof {
        if let Some(test) = &evidence.cargo_test {
            record["cargo_test"] = json!(test);
        }
        if evidence.no_tests_executed {
            record["no_tests_executed"] = json!(true);
        }
    }
    record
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
                let mut locator = json!({
                    "version_id": index + 1, "sha256_at_read": digest,
                    "read_execution_id": exchange.intent.execution_id,
                    "range": [start_line, end_line],
                });
                if let Some(page) = &exchange.result.file_read_page {
                    locator["original_file_read_page"] = json!(page);
                }
                locator
            });
            if ranges.len() == 32 {
                break;
            }
        }
    }
    ranges
}

fn archived_artifact_pages(
    history: &[ToolExchange],
    through: usize,
) -> BTreeMap<&str, &FileReadPage> {
    let mut latest = BTreeMap::<&str, (usize, Option<&FileReadPage>)>::new();
    for (index, exchange) in history.iter().enumerate() {
        let ToolCall::ReadArtifact {
            id,
            start_line,
            end_line,
        } = &exchange.intent.call
        else {
            continue;
        };
        let page = exchange.result.file_read_page.as_deref();
        if exchange.result.status != ToolStatus::Ok || (page.is_none() && end_line.is_some()) {
            // Old receipts for bounded reads omitted the page even when there were more lines.
            continue;
        }
        if latest.get(id.as_str()).is_some_and(|(_, previous)| {
            !advances_artifact_cursor(*previous, start_line.unwrap_or(1), *end_line, page)
        }) {
            continue;
        }
        latest.insert(id, (index, page));
    }
    let mut archived: Vec<_> = latest
        .into_iter()
        .filter_map(|(id, (index, page))| {
            let page = page.filter(|page| page.next_start_line.is_some() && index < through)?;
            Some((index, id, page))
        })
        .collect();
    archived.sort_unstable_by_key(|(index, _, _)| std::cmp::Reverse(*index));
    archived
        .into_iter()
        .take(32)
        .map(|(_, id, page)| (id, page))
        .collect()
}

fn advances_artifact_cursor(
    previous: Option<&FileReadPage>,
    start: usize,
    end: Option<usize>,
    page: Option<&FileReadPage>,
) -> bool {
    let Some(pending) = previous.and_then(|page| page.next_start_line) else {
        return false;
    };
    // A separate lookup may inspect any line. Only continuous coverage settles the pending range.
    start <= pending
        && end.is_none_or(|end| end >= pending)
        && page
            .and_then(|page| page.next_start_line)
            .is_none_or(|next| next > pending)
}

fn command_diagnostic(text: &str) -> &str {
    let Some((_, excerpt)) = text.split_once("[failure excerpt]\n") else {
        return diagnostic_tail(text);
    };
    let (excerpt, _) = excerpt.split_once("\nstderr:\n").unwrap_or((excerpt, ""));
    excerpt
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
    use crate::ports::{FileReadDigest, ToolIntent, ToolResult};

    #[test]
    fn final_batch_requires_successful_versioned_file_reads() {
        let mut result = ToolResult::new(ToolStatus::Ok, "7 | current source");
        result.file_read_sha256 = Some(Box::new(FileReadDigest("current".into())));
        let read = ToolExchange {
            intent: ToolIntent {
                execution_id: "source-read".into(),
                batch_id: Some("one-batch".into()),
                replay: None,
                call: ToolCall::ReadFile {
                    path: "src/lib.rs".into(),
                    start_line: Some(7),
                    end_line: Some(7),
                },
                effect: Effect::ReadOnly,
            },
            result,
        };
        assert!(final_file_read_batch(std::slice::from_ref(&read)).is_none());
        let mut companion = read.clone();
        companion.intent.execution_id = "second-read".into();
        assert!(final_file_read_batch(&[read.clone(), companion]).is_some());
        let mut failed = read.clone();
        failed.result.status = ToolStatus::Error;
        let mut unproved = read.clone();
        unproved.result.file_read_sha256 = None;
        let mut verify = read.clone();
        verify.intent.call = ToolCall::Verify {
            criterion_id: "behavior".into(),
        };
        verify.intent.effect = Effect::Command;
        for other in [failed, unproved, verify] {
            assert!(final_file_read_batch(&[read.clone(), other]).is_none());
        }
        assert!(final_file_read_batch(&[]).is_none());
    }

    #[test]
    fn archived_artifact_cursor_only_advances_with_contiguous_successful_pages() {
        let read = |status, start, end, coverage: Option<(usize, Option<usize>)>| {
            let mut result = ToolResult::new(status, "log preview");
            result.file_read_page = coverage.map(|(last, next)| {
                Box::new(FileReadPage {
                    first_line: start,
                    last_complete_line: Some(last),
                    next_start_line: next,
                    oversized_line: None,
                })
            });
            ToolExchange {
                intent: ToolIntent {
                    execution_id: "artifact-read".into(),
                    batch_id: None,
                    replay: None,
                    call: ToolCall::ReadArtifact {
                        id: "diagnostic-log".into(),
                        start_line: Some(start),
                        end_line: end,
                    },
                    effect: Effect::ReadOnly,
                },
                result,
            }
        };
        let first = read(ToolStatus::Ok, 1, None, Some((54, Some(55))));
        let newer = read(ToolStatus::Ok, 52, Some(72), Some((72, Some(73))));
        for separate_lookup in [
            read(ToolStatus::Ok, 1, Some(10), None),
            read(ToolStatus::Ok, 1, Some(10), Some((10, Some(11)))),
            read(ToolStatus::Error, 55, None, None),
            read(ToolStatus::Ok, 100, None, Some((120, None))),
        ] {
            let history = [first.clone(), separate_lookup];
            for through in [1, 2] {
                assert_eq!(
                    archived_artifact_pages(&history, through)["diagnostic-log"].next_start_line,
                    Some(55)
                );
            }
        }
        assert!(archived_artifact_pages(&[first.clone(), newer.clone()], 1).is_empty());
        assert_eq!(
            archived_artifact_pages(&[first.clone(), newer.clone()], 2)["diagnostic-log"]
                .next_start_line,
            Some(73)
        );
        let exhausted = read(ToolStatus::Ok, 73, Some(90), Some((80, None)));
        let earlier = read(ToolStatus::Ok, 1, Some(10), Some((10, Some(11))));
        assert!(
            archived_artifact_pages(&[first.clone(), newer.clone(), exhausted, earlier], 4)
                .is_empty()
        );
        let legacy_exhausted = read(ToolStatus::Ok, 73, None, None);
        assert!(archived_artifact_pages(&[first, newer, legacy_exhausted], 3).is_empty());
    }

    #[test]
    fn checkpoint_keeps_truncated_read_coverage_separate_from_the_requested_range() {
        use crate::ports::{FileReadDigest, FileReadPage};

        let mut result = ToolResult::new(
            ToolStatus::Ok,
            "src/main.rs sha256=digest\n5 | source\n\n[preview truncated]",
        );
        result.file_read_sha256 = Some(Box::new(FileReadDigest("digest".into())));
        result.file_read_page = Some(Box::new(FileReadPage {
            first_line: 5,
            last_complete_line: Some(5),
            next_start_line: Some(6),
            oversized_line: None,
        }));
        let history = [ToolExchange {
            intent: ToolIntent {
                execution_id: "read".into(),
                batch_id: Some("one".into()),
                replay: None,
                call: ToolCall::ReadFile {
                    path: "src/main.rs".into(),
                    start_line: Some(5),
                    end_line: Some(90),
                },
                effect: Effect::ReadOnly,
            },
            result,
        }];
        let ranges = observed_file_ranges(&history);
        let locator = &ranges["src/main.rs"];
        assert_eq!(locator["range"], json!([5, 90]));
        assert_eq!(locator["original_file_read_page"]["last_complete_line"], 5);
        assert_eq!(locator["original_file_read_page"]["next_start_line"], 6);
    }

    #[test]
    fn archived_check_retains_named_failure_and_receipt_location() {
        use crate::ports::{CargoTestEvidence, CargoTestStatus, VerificationEvidence};

        let snapshot = Snapshot {
            fingerprint: "before-edit".into(),
            head: None,
        };
        let mut result = ToolResult::new(ToolStatus::Error, "Required test was ignored");
        result.verification_evidence = Some(Box::new(VerificationEvidence {
            task_revision: 1,
            criterion_id: "behavior".into(),
            argv: vec!["cargo".into(), "test".into()],
            exit_code: Some(0),
            before: snapshot.clone(),
            after: Some(snapshot.clone()),
            cargo_test: Some(CargoTestEvidence {
                name: "parse::quote".into(),
                status: CargoTestStatus::NotPassed,
            }),
            no_tests_executed: false,
            isolated_input: None,
            legacy: false,
        }));
        let exchange = ToolExchange {
            intent: ToolIntent {
                execution_id: "check-ignored".into(),
                batch_id: None,
                replay: None,
                call: ToolCall::Verify {
                    criterion_id: "behavior".into(),
                },
                effect: Effect::Command,
            },
            result,
        };
        let task: Task = serde_json::from_value(json!({
            "id": "test", "revision": 1, "goal": "Check quoting", "constraints": [],
            "acceptance_criteria": [{
                "id": "behavior", "requirement": "Run parse::quote", "argv": ["cargo", "test"],
                "kind": {"cargo_test": {"name": "parse::quote"}}
            }],
            "allowed_commands": []
        }))
        .unwrap();
        let archived = checkpoint_projection(std::slice::from_ref(&exchange), &task, &snapshot);
        let proof = &archived["context_checkpoint"]["previous_checks"]["behavior"];
        assert_eq!(proof["cargo_test"]["status"], "not_passed");
        assert_eq!(proof["cargo_test"]["name"], "parse::quote");
        assert_eq!(proof["execution_id"], "check-ignored");
        assert_eq!(proof["acceptance_gap"], "failed");
        assert_eq!(proof["workspace"], "before-edit");
        assert_eq!(proof["untrusted_log_tail"], "Required test was ignored");

        let mut latest = exchange.clone();
        latest.intent.execution_id = "check-before-spawn".into();
        latest.result = ToolResult::new(ToolStatus::Error, "Command could not start");
        let archived = checkpoint_projection(&[exchange, latest], &task, &snapshot);
        let proof = &archived["context_checkpoint"]["previous_checks"]["behavior"];
        assert_eq!(proof["acceptance_gap"], "failed");
        assert_eq!(proof["execution_id"], "check-before-spawn");
        assert!(proof["cargo_test"].is_null());
        assert_eq!(proof["untrusted_log_tail"], "Command could not start");
    }

    #[test]
    fn archived_solution_commands_keep_distinct_receipts_by_exact_argv() {
        use crate::ports::VerificationEvidence;

        let task: Task = serde_json::from_value(json!({
            "id": "test", "revision": 2, "goal": "Preserve import and export behavior", "constraints": [],
            "acceptance_criteria": [{
                "id": "solution-command", "requirement": "Run the registered build", "argv": ["cargo", "check"]
            }],
            "allowed_commands": [["cargo","test","imports"], ["cargo","test","exports"]],
        })).unwrap();
        let snapshot = |fingerprint: &str| Snapshot {
            fingerprint: fingerprint.into(),
            head: None,
        };
        let checked =
            |id: &str, call: ToolCall, argv: &[&str], state: &str, output: &str, exit: i32| {
                let status = if exit == 0 {
                    ToolStatus::Ok
                } else {
                    ToolStatus::Error
                };
                let mut result = ToolResult::new(status, output);
                result.verification_evidence = Some(Box::new(VerificationEvidence {
                    task_revision: 2,
                    criterion_id: "solution-command".into(),
                    argv: argv.iter().map(|part| (*part).into()).collect(),
                    exit_code: Some(exit),
                    before: snapshot(state),
                    after: Some(snapshot(state)),
                    cargo_test: None,
                    no_tests_executed: false,
                    isolated_input: None,
                    legacy: false,
                }));
                ToolExchange {
                    intent: ToolIntent {
                        execution_id: id.into(),
                        batch_id: None,
                        replay: None,
                        call,
                        effect: Effect::Command,
                    },
                    result,
                }
            };
        let behavior = |name: &str| ToolCall::VerifyCommand {
            argv: vec!["cargo".into(), "test".into(), name.into()],
        };
        let first = checked(
            "first-imports",
            behavior("imports"),
            &["cargo", "test", "imports"],
            "before",
            "Imports passed.",
            0,
        );
        let registered = checked(
            "registered-build",
            ToolCall::Verify {
                criterion_id: "solution-command".into(),
            },
            &["cargo", "check"],
            "intermediate",
            "Compiled.",
            0,
        );
        let latest = checked(
            "latest-imports",
            behavior("imports"),
            &["cargo", "test", "imports"],
            "intermediate",
            "Import returned the wrong value.",
            1,
        );
        let exports = checked(
            "exports",
            behavior("exports"),
            &["cargo", "test", "exports"],
            "after",
            "Exports passed.",
            0,
        );
        let mut skipped = latest.clone();
        skipped.intent.execution_id = "skipped-imports".into();
        skipped.result = ToolResult::new(ToolStatus::Skipped, "Skipped.");
        let mut prior_revision = exports.clone();
        prior_revision.intent.execution_id = "older-contract".into();
        prior_revision
            .result
            .verification_evidence
            .as_mut()
            .unwrap()
            .task_revision = 1;
        let archived = checkpoint_projection(
            &[first, registered, latest, exports, skipped, prior_revision],
            &task,
            &snapshot("after"),
        );
        let checkpoint = &archived["context_checkpoint"];
        assert_eq!(
            checkpoint["previous_checks"]["solution-command"]["execution_id"],
            "registered-build"
        );
        let commands = checkpoint["previous_behavior_checks"].as_array().unwrap();
        let [exports, imports] = commands.as_slice() else {
            panic!("expected one receipt for each behavioral command");
        };
        assert_eq!(exports["argv"], json!(["cargo", "test", "exports"]));
        assert_eq!(exports["execution_id"], "exports");
        assert_eq!(exports["workspace"], "after");
        assert_eq!(exports["workspace_after"], "after");
        assert_eq!(exports["exit_code"], 0);
        assert_eq!(imports["argv"], json!(["cargo", "test", "imports"]));
        assert_eq!(imports["execution_id"], "latest-imports");
        assert_eq!(imports["workspace"], "intermediate");
        assert_eq!(imports["status"], "error");
        assert_eq!(imports["exit_code"], 1);
        assert_eq!(
            imports["untrusted_log_tail"],
            "Import returned the wrong value."
        );

        let wrong_proof = checked(
            "mismatched-imports",
            behavior("imports"),
            &["cargo", "test", "exports"],
            "after",
            "Wrong invocation.",
            0,
        );
        let mismatched = checkpoint_projection(&[wrong_proof], &task, &snapshot("after"));
        let record = &mismatched["context_checkpoint"]["previous_behavior_checks"][0];
        assert_eq!(record["argv"], json!(["cargo", "test", "imports"]));
        assert_eq!(record["status"], "uncertain");
        assert_eq!(record["proof_matches_argv"], false);
        assert!(record["exit_code"].is_null() && record["workspace_after"].is_null());
    }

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
