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
    ) -> ToolProgress {
        // Include any runtime work since the last settled model batch. New
        // evidence from an automatic check can also end the repeated streak.
        let since_last = std::mem::replace(&mut self.observed, history.len());
        let (past, current) = history.split_at(since_last);
        let model_batch = &history[batch_start..];
        let executed = |entry: &ToolExchange| entry.result.status != ToolStatus::Skipped;
        if !model_batch.iter().any(executed)
            || current.iter().enumerate().any(|(offset, entry)| {
                let presentation =
                    (since_last + offset >= batch_start).then_some((shown_reads, retained_from));
                executed(entry) && advances(entry, past, presentation)
            })
        {
            self.repeated_batches = 0;
            return ToolProgress::Continue;
        }

        self.repeated_batches += 1;
        match self.repeated_batches {
            STALL_AFTER => ToolProgress::Stalled,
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
                stall.observe_batch(&history, start, &shown, 0),
                ToolProgress::Continue
            ));
            history.push(read());
        }
        assert!(matches!(
            stall.observe_batch(&history, 2, &shown, 0),
            ToolProgress::Redirect(_)
        ));
        history.push(read());
        // The old raw receipts cannot stop the first restoration after compaction.
        assert!(matches!(
            stall.observe_batch(&history, 3, &shown, 3),
            ToolProgress::Continue
        ));
        for start in 4..7 {
            history.push(read());
            let result = stall.observe_batch(&history, start, &shown, 3);
            assert!(matches!(
                (start, result),
                (4, ToolProgress::Continue)
                    | (5, ToolProgress::Redirect(_))
                    | (6, ToolProgress::Stalled)
            ));
        }
    }
}
