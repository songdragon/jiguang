use std::collections::BTreeSet;

use crate::{
    context::PresentedReads,
    model::MAX_TOOL_BATCH,
    ports::{ToolExchange, ToolStatus},
};

const STALL_AFTER: u8 = 3;

pub(super) enum ToolProgress {
    Continue,
    Redirect(String),
    Stalled,
}

/// Observe settled model batches against evidence from prior rounds.
#[derive(Default)]
pub(super) struct StallGuard {
    observed: usize,
    repeated_batches: u8,
}

impl StallGuard {
    pub(super) fn observe_batch(
        &mut self,
        history: &[ToolExchange],
        batch_start: usize,
        shown_reads: &PresentedReads,
        retained_from: usize,
        mut observed_reads: Option<&mut PresentedReads>,
    ) -> ToolProgress {
        // Include any runtime work since the last settled model batch. New
        // evidence from an automatic check can also end the repeated streak.
        let since_last = std::mem::replace(&mut self.observed, history.len());
        let (past, current) = history.split_at(since_last);
        let model_batch = &history[batch_start..];
        let executed = |entry: &ToolExchange| entry.result.status != ToolStatus::Skipped;
        let mut advanced = false;
        let mut restored = false;
        for (offset, entry) in current
            .iter()
            .enumerate()
            .filter(|(_, entry)| executed(entry))
        {
            if let Some(observed) = observed_reads.as_deref_mut() {
                if entry.invalidates_file_versions() {
                    observed.clear();
                }
                if let Some(already_seen) = observed.covers_source(entry) {
                    restored |= already_seen && shown_reads.covers_source(entry) == Some(false);
                    advanced |= !already_seen;
                    observed.record_observation(entry);
                    continue;
                }
            }
            let presentation =
                (since_last + offset >= batch_start).then_some((shown_reads, retained_from));
            advanced |= advances(entry, past, presentation);
        }
        if advanced || !model_batch.iter().any(executed) {
            self.repeated_batches = 0;
            return ToolProgress::Continue;
        }

        self.repeated_batches = self.repeated_batches.saturating_add(1);
        // A restored range may be used once after a window transition. Keep the
        // streak so restoring old source cannot renew progress indefinitely.
        if restored && self.repeated_batches == STALL_AFTER {
            return ToolProgress::Redirect("Previously read source is visible again. Use it for the active change or identify the particular missing source fact.".into());
        }
        match self.repeated_batches {
            n if n >= STALL_AFTER => ToolProgress::Stalled,
            n if n + 1 == STALL_AFTER => {
                let tools: BTreeSet<_> = model_batch
                    .iter()
                    .filter(|entry| executed(entry))
                    .map(|entry| entry.intent.call.wire_name())
                    .collect();
                ToolProgress::Redirect(format!(
                    "No new tool evidence in two consecutive batches ({}). Use the recorded observations. For a pending check, make a justified repair or inspect one missing source fact before retrying the same calls.",
                    tools.into_iter().collect::<Vec<_>>().join(", ")
                ))
            }
            _ => ToolProgress::Continue,
        }
    }
}

fn advances(
    entry: &ToolExchange,
    past: &[ToolExchange],
    presentation: Option<(&PresentedReads, usize)>,
) -> bool {
    let past = match presentation
        .and_then(|(shown, from)| shown.covers(entry).map(|covered| (covered, from)))
    {
        Some((true, _)) => return false,
        // A compacted read is eligible to restore source after a window change.
        // Retain comparison to repeats already executed in the new window.
        Some((false, from)) => &past[from.min(past.len())..],
        None => past,
    };
    let changed_bytes = entry
        .confirmed_file_edits()
        .iter()
        .any(|change| change.before.as_deref() != Some(change.after.as_str()));
    changed_bytes
        || !past.iter().rev().take(MAX_TOOL_BATCH).any(|earlier| {
            earlier.intent.call == entry.intent.call
                && earlier.intent.effect == entry.intent.effect
                && earlier.result == entry.result
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Effect, FileReadDigest, ToolCall, ToolIntent, ToolResult};

    fn read() -> ToolExchange {
        let mut result = ToolResult::new(ToolStatus::Ok, "notes.txt sha256=one\n7 | original\n");
        result.file_read_sha256 = Some(Box::new(FileReadDigest("one".into())));
        ToolExchange {
            intent: ToolIntent {
                execution_id: "read".into(),
                batch_id: None,
                call: ToolCall::ReadFile {
                    path: "notes.txt".into(),
                    start_line: Some(7),
                    end_line: Some(7),
                },
                effect: Effect::ReadOnly,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn a_read_of_archived_source_recovers_progress_only_once_in_the_new_window() {
        let mut stall = StallGuard::default();
        let mut history = vec![read()];
        let shown = PresentedReads::default();
        for start in 0..2 {
            assert!(matches!(
                stall.observe_batch(&history, start, &shown, 0, None),
                ToolProgress::Continue
            ));
            history.push(read());
        }
        assert!(matches!(
            stall.observe_batch(&history, 2, &shown, 0, None),
            ToolProgress::Redirect(_)
        ));
        history.push(read());
        // The old raw receipts cannot stop the first restoration after compaction.
        assert!(matches!(
            stall.observe_batch(&history, 3, &shown, 3, None),
            ToolProgress::Continue
        ));
        for start in 4..7 {
            history.push(read());
            let result = stall.observe_batch(&history, start, &shown, 3, None);
            assert!(matches!(
                (start, result),
                (4, ToolProgress::Continue)
                    | (5, ToolProgress::Redirect(_))
                    | (6, ToolProgress::Stalled)
            ));
        }
    }
    #[test]
    fn restoration_does_not_reset_adaptive_stall_and_new_version_does() {
        let mut stall = StallGuard::default();
        let mut history = Vec::new();
        let mut observed = PresentedReads::default();
        let shown = PresentedReads::default();
        for start in 0..4 {
            history.push(read());
            let result = stall.observe_batch(&history, start, &shown, start, Some(&mut observed));
            assert!(matches!(
                (start, result),
                (0 | 1, ToolProgress::Continue) | (2 | 3, ToolProgress::Redirect(_))
            ));
        }
        history.push(read());
        assert!(matches!(
            stall.observe_batch(&history, 4, &shown, 4, Some(&mut observed)),
            ToolProgress::Stalled
        ));
        let mut different_sha = read();
        different_sha.result.output = "notes.txt sha256=two\n7 | changed\n".into();
        different_sha.result.file_read_sha256 = Some(Box::new(FileReadDigest("two".into())));
        history.push(different_sha);
        assert!(matches!(
            stall.observe_batch(&history, 5, &shown, 5, Some(&mut observed)),
            ToolProgress::Continue
        ));
    }
}
