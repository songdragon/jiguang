use std::{borrow::Cow, path::Path};

use super::{
    Context, ModelRequest, PriorObservation, PromptItem, SourceView, base_instructions_for,
    same_batch, source_view, successful_discovery,
};
use crate::ports::{ToolExchange, ToolStatus};

const RECENT_DISCOVERY_RESULTS: usize = 4;
const PREVIEW_BYTES: usize = 384;
const RETAINED_DISCOVERY_GUIDANCE: &str = concat!(
    "Continue from the retained discovery below. Start with task-named source. ",
    "If an edit is clear, make it using the shown version or digest. Otherwise inspect only the missing symbol or range. ",
    "Avoid repeating an identical read or search. The root project instructions are already included. ",
    "Open linked files relevant to the requested change.",
);

impl Context<'_> {
    pub(crate) fn is_opening_discovery(&self) -> bool {
        self.workspace == self.baseline
            && self.changed_paths.is_empty()
            && self.recovery_start.is_none()
            && self.assistant_replays.is_empty()
            && !self.can_project_prewrite()
            && self.history.iter().all(successful_discovery)
    }

    pub(crate) fn can_compact_opening_discovery(&self) -> bool {
        !self.history.is_empty() && self.is_opening_discovery()
    }

    pub(crate) fn opening_has_named_source(&self) -> bool {
        self.can_compact_opening_discovery()
            && self
                .source_history()
                .0
                .iter()
                .filter_map(source_view::observed_read)
                .any(|(path, _, source)| {
                    !source.is_empty() && self.task.names_path(Path::new(path))
                })
    }

    pub(crate) fn repeats_opening_discovery(&self) -> bool {
        self.can_compact_opening_discovery()
            && self.history.split_last().is_some_and(|(latest, earlier)| {
                earlier.iter().rev().take(8).any(|entry| {
                    entry.intent.call == latest.intent.call && entry.result == latest.result
                })
            })
    }

    pub(crate) fn opening_discovery_request(&self, max_output_tokens: u64) -> ModelRequest<'_> {
        let mut items = vec![PromptItem::Instructions(base_instructions_for(
            self.profile,
        ))];
        if let Some(instructions) = self.profile.instructions() {
            items.push(PromptItem::Instructions(instructions));
        }
        self.append_task(&mut items, false);
        items.push(PromptItem::Feedback(RETAINED_DISCOVERY_GUIDANCE.into()));
        self.append_opening_observations(&mut items);
        let (history, omitted) = self.source_history();
        if let Some(source) =
            SourceView::opening_discovery(history, omitted, self.task, self.profile)
        {
            items.push(PromptItem::SourceView(source));
        }
        if !self.feedback.is_empty() {
            items.push(PromptItem::Feedback(self.feedback.into()));
        }
        self.append_user_input(&mut items);
        ModelRequest {
            items,
            tools: self.tools,
            max_output_tokens,
            allow_tools: self.remaining_tool_calls > 0,
        }
    }

    pub(crate) fn append_first_edit_focus<'a>(&'a self, request: &mut ModelRequest<'a>) {
        if self
            .history
            .iter()
            .any(|entry| !entry.confirmed_file_edits().is_empty())
        {
            return;
        }
        let (history, offset) = self.source_history();
        let stalled = two_batches_without_evidence(history);
        let hint = if let Some((index, entry, path, digest)) = self.editable_read(history) {
            if !request
                .items
                .iter()
                .any(|item| shows_read(item, path, digest))
                && let Some(view) = SourceView::first_edit_read(offset + index, entry)
            {
                request.items.push(PromptItem::SourceView(view));
            }
            format!(
                "First edit focus: current source is available for {path:?}. If it shows the required edit point, submit one focused patch with the current SHA-256. Otherwise inspect the one missing definition, caller, or source range needed to make that edit. Use the next relevant registered check after the change."
            )
        } else if stalled {
            "First edit focus: the last two tool batches provided no new evidence. Use the observed locations to choose one specific missing source range or caller. Read that range, or narrow a literal search within the likely module. Consult the project instructions already in the task for the appropriate entry point.".into()
        } else {
            return;
        };
        request.items.push(PromptItem::Feedback(hint.into()));
    }

    fn editable_read<'a>(
        &self,
        history: &'a [ToolExchange],
    ) -> Option<(usize, &'a ToolExchange, &'a str, &'a str)> {
        let named = self.task.named_files();
        let mut reads = history
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, entry)| !entry.invalidates_file_versions())
            .filter_map(|(index, entry)| {
                let (path, digest, source) = source_view::observed_read(entry)?;
                (!source.trim().is_empty()).then_some((index, entry, path, digest))
            });
        reads.find(|(_, _, path, _)| {
            self.task.names_path(Path::new(path))
                || (named.is_empty() && is_implementation_path(path))
        })
    }

    fn append_opening_observations<'a>(&'a self, items: &mut Vec<PromptItem<'a>>) {
        let mut unique = Vec::new();
        for entry in self.history.iter().rev() {
            if source_view::observed_read(entry).is_some() || unique.contains(&&entry.intent.call) {
                continue;
            }
            unique.push(&entry.intent.call);
            let mut result = entry.result.clone();
            let preview = source_view::complete_prefix(&result.output, PREVIEW_BYTES);
            if preview.len() < result.output.len() {
                result.output = format!("{preview}\n[Discovery preview shortened.]");
            }
            items.push(PromptItem::Observation(PriorObservation::from_result(
                entry,
                Cow::Owned(result),
            )));
            if unique.len() == RECENT_DISCOVERY_RESULTS {
                break;
            }
        }
    }
}

fn shows_read(item: &PromptItem<'_>, path: &str, digest: &str) -> bool {
    let result = match item {
        PromptItem::Observation(observation) => &observation.result,
        PromptItem::ToolResult { result, .. } => result,
        PromptItem::SourceView(view) => return view.includes_version(path, digest),
        _ => return false,
    };
    result
        .file_read_sha256
        .as_ref()
        .is_some_and(|sha| sha.0 == digest)
        && result
            .output
            .starts_with(&format!("{path} sha256={digest}\n"))
        && result
            .output
            .lines()
            .nth(1)
            .is_some_and(|line| !line.starts_with('['))
}

fn is_implementation_path(path: &str) -> bool {
    let path = Path::new(path);
    !path.starts_with("docs")
        && path
            .extension()
            .is_some_and(|extension| !matches!(extension.to_str(), Some("md" | "txt" | "rst")))
}

fn two_batches_without_evidence(history: &[ToolExchange]) -> bool {
    let mut earlier = history;
    (0..2).all(|_| {
        let Some(batch) = earlier.chunk_by(same_batch).next_back() else {
            return false;
        };
        earlier = &earlier[..earlier.len() - batch.len()];
        !batch
            .iter()
            .any(|latest| fresh_observation(latest, earlier))
    })
}

fn fresh_observation(latest: &ToolExchange, earlier: &[ToolExchange]) -> bool {
    let observed =
        latest.result.status == ToolStatus::Ok || latest.result.verification_evidence.is_some();
    observed
        && !earlier
            .iter()
            .rev()
            .take_while(|entry| !entry.invalidates_file_versions())
            .any(|entry| {
                entry.intent.call == latest.intent.call
                    && entry.result.status == latest.result.status
                    && entry.result.output == latest.result.output
                    && entry.result.file_read_sha256 == latest.result.file_read_sha256
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Effect, ToolCall, ToolIntent, ToolResult};

    #[test]
    fn opening_redirect_requires_two_batches_without_new_observations() {
        let search = |round: usize, text: &str| ToolExchange {
            intent: ToolIntent {
                execution_id: format!("search-{round}"),
                batch_id: Some(round.to_string()),
                call: ToolCall::Search {
                    query: "lookup".into(),
                    path: None,
                },
                effect: Effect::ReadOnly,
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, text),
        };
        let mut history = vec![search(1, "same"), search(2, "same")];
        assert!(!two_batches_without_evidence(&history));
        history.push(search(3, "same"));
        assert!(two_batches_without_evidence(&history));
        history.push(search(4, "new"));
        assert!(!two_batches_without_evidence(&history));
    }
}
