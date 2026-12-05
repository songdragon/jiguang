use std::{borrow::Cow, path::Path};

use super::{
    Context, FILE_VERSION_INSTRUCTIONS, INSTRUCTIONS, ModelRequest, PriorObservation, PromptItem,
    SourceView, source_view, successful_discovery,
};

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
        let mut items = vec![PromptItem::Instructions(
            if self.profile.uses_version_id() {
                FILE_VERSION_INSTRUCTIONS
            } else {
                INSTRUCTIONS
            },
        )];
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
