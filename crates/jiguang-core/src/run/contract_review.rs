use std::{collections::VecDeque, ops::RangeInclusive};

use crate::{
    event::Ledger,
    model::{InputEstimateMethod, InputTokenEstimate, TokenReservation, Usage},
    ports::{Snapshot, ToolExecutor, WorkControl},
};

pub(crate) const DIFF_PREVIEW_BYTES: usize = 12 * 1024;
pub(super) const MIN_DIFF_PREVIEW_BYTES: usize = 1024;
pub(super) const SOURCE_PREVIEW_BYTES: usize = 2048;
pub(super) const MIN_SOURCE_PREVIEW_BYTES: usize = 512;

#[derive(Default)]
pub(crate) struct ReviewUsage {
    pending_bytes: Option<u64>,
    samples: VecDeque<(u64, u64)>,
}

impl ReviewUsage {
    pub(crate) fn begin_run(&mut self, compatible: bool) {
        let interrupted = self.pending_bytes.take().is_some();
        if !compatible || interrupted {
            self.samples.clear();
        }
    }

    pub(crate) fn begin_request(&mut self, bytes: usize, review: bool) {
        self.pending_bytes = review.then_some(bytes as u64).filter(|bytes| *bytes > 0);
    }

    pub(crate) fn settle(
        &mut self,
        usage: Option<Usage>,
        reservation: Option<TokenReservation>,
        accepted: bool,
    ) {
        let Some(bytes) = self.pending_bytes.take() else {
            return;
        };
        let Some(usage) = usage.filter(|usage| usage.input_tokens > 0) else {
            self.samples.clear();
            return;
        };
        if reservation.is_some_and(|reservation| {
            matches!(
                reservation.input.method,
                InputEstimateMethod::ReceiptCalibrated
            ) && usage.input_tokens > reservation.input.tokens
        }) {
            self.samples.clear();
        } else if accepted {
            self.samples.push_back((bytes, usage.input_tokens));
            if self.samples.len() > 4 {
                self.samples.pop_front();
            }
        }
    }

    pub(super) fn estimate(&self, request: &[u8]) -> Option<InputTokenEstimate> {
        let bytes = request.len() as u64;
        let mut comparable = self
            .samples
            .iter()
            .filter(|(sample, _)| {
                bytes >= sample.div_ceil(2) && bytes <= sample.saturating_add(sample / 4)
            })
            .map(|(sample, tokens)| tokens.saturating_mul(bytes).div_ceil(*sample));
        let head = comparable.next()?;
        let second = comparable.next()?;
        let highest = comparable.fold(head.max(second), u64::max);
        let non_ascii = request.iter().filter(|byte| !byte.is_ascii()).count() as u64;
        Some(InputTokenEstimate {
            tokens: highest
                .saturating_add(bytes.div_ceil(8))
                .saturating_add(non_ascii)
                .saturating_add(512),
            method: InputEstimateMethod::ReceiptCalibrated,
        })
    }
}

pub(crate) struct ContractReview {
    pub(super) snapshot: Snapshot,
    diff: String,
    pub(crate) history_start: usize,
    changed_ranges: Vec<(String, RangeInclusive<usize>)>,
}

impl ContractReview {
    pub(super) async fn capture(
        tools: &mut impl ToolExecutor,
        snapshot: &Snapshot,
        ledger: &Ledger,
        work: &WorkControl,
    ) -> Result<Self, String> {
        let diff = tools.review_changes(work).await?;
        if tools.snapshot(work).await? != *snapshot {
            return Err("Workspace changed while capturing the contract review diff.".into());
        }
        // A check whose before and after snapshots agree cannot invalidate source observations.
        let history_start = ledger
            .history
            .iter()
            .rposition(crate::ports::ToolExchange::may_change_workspace)
            .map_or(0, |index| index + 1)
            .max(ledger.history.len() - ledger.revision_history().len());
        Ok(Self {
            snapshot: snapshot.clone(),
            changed_ranges: changed_ranges(&diff),
            diff,
            history_start,
        })
    }

    pub(crate) fn changed_source<'a>(
        &self,
        path: &str,
        source: &'a str,
    ) -> Option<(usize, &'a str)> {
        self.changed_ranges
            .iter()
            .filter(|(hunk_path, _)| hunk_path == path)
            .filter_map(|(_, range)| intersect_observation(source, range))
            .max_by_key(|(coverage, _)| *coverage)
    }

    pub(crate) fn diff_preview(&self, limit: usize) -> (&str, bool) {
        if self.diff.len() <= limit {
            return (&self.diff, false);
        }
        let mut end = limit;
        while !self.diff.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = &self.diff[..end];
        (
            prefix.rsplit_once('\n').map_or(prefix, |(lines, _)| lines),
            true,
        )
    }
}

fn changed_ranges(diff: &str) -> Vec<(String, RangeInclusive<usize>)> {
    let mut path = None;
    let mut in_hunk = false;
    let mut ranges = Vec::new();
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            path = None;
            in_hunk = false;
        } else if !in_hunk && let Some(candidate) = line.strip_prefix("+++ b/") {
            path = Some(candidate.trim_end_matches('\t'));
        } else if let Some(path) = path
            && let Some(range) = new_range(line)
        {
            in_hunk = true;
            ranges.push((path.to_owned(), range));
        }
    }
    ranges
}

fn new_range(line: &str) -> Option<RangeInclusive<usize>> {
    let (_, new) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let new = new.split_ascii_whitespace().next()?;
    let (start, count) = new.split_once(',').unwrap_or((new, "1"));
    let start: usize = start.parse().ok().filter(|start| *start > 0)?;
    let count: usize = count.parse().ok().filter(|count| *count > 0)?;
    Some(start..=start.checked_add(count - 1)?)
}

fn intersect_observation<'a>(
    source: &'a str,
    range: &RangeInclusive<usize>,
) -> Option<(usize, &'a str)> {
    let rows = source.split_inclusive('\n').scan(0, |offset, row| {
        let start = *offset;
        *offset += row.len();
        Some((start, *offset, row))
    });
    let mut matches = rows.filter(|(_, _, row)| {
        row.split_once(" | ")
            .and_then(|(number, _)| number.parse().ok())
            .is_some_and(|line| range.contains(&line))
    });
    let (start, mut end, _) = matches.next()?;
    let mut coverage = 1;
    for (_, last, _) in matches {
        end = last;
        coverage += 1;
    }
    Some((coverage, &source[start..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_preview_uses_complete_lines_and_utf8() {
        let review = ContractReview {
            snapshot: Snapshot {
                fingerprint: "fixture".into(),
                head: None,
            },
            diff: "旧\n+ 変更\n+ later".into(),
            history_start: 0,
            changed_ranges: Vec::new(),
        };
        assert_eq!(review.diff_preview(2), ("", true));
        assert_eq!(review.diff_preview(8), ("旧", true));
        assert_eq!(review.diff_preview(64), ("旧\n+ 変更\n+ later", false));
    }

    #[test]
    fn source_excerpt_starts_at_the_current_side_of_the_hunk() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n+++ b/src/lib.rs\n@@ -8 +12,2 @@\n+new\n+++ b/fake.rs\n@@ -100 +104 @@\n-old\n+second\n@@ -120 +124,0 @@\n-removed";
        let ranges = changed_ranges(diff);
        assert_eq!(
            ranges,
            [
                ("src/lib.rs".to_owned(), 12..=13),
                ("src/lib.rs".to_owned(), 104..=104)
            ]
        );
        let source = "11 | before\n12 | new\n13 | second\n14 | after\n";
        assert_eq!(
            intersect_observation(source, &ranges[0].1),
            Some((2, "12 | new\n13 | second\n"))
        );
        assert!(intersect_observation("14 | newer read elsewhere\n", &ranges[0].1).is_none());
    }

    #[test]
    fn calibrates_similar_reviews_across_runs_until_actual_input_exceeds_estimate() {
        let mut meter = ReviewUsage::default();
        let settle = |meter: &mut ReviewUsage, input_tokens, reservation| {
            meter.settle(
                Some(Usage {
                    input_tokens,
                    output_tokens: 20,
                }),
                reservation,
                true,
            );
        };
        let body = vec![b'a'; 18_000];
        meter.begin_request(20_508, true);
        settle(&mut meter, 4625, None);
        assert!(meter.estimate(&body).is_none());
        meter.begin_run(true);
        meter.begin_request(17_265, true);
        settle(&mut meter, 3879, None);
        let estimate = meter.estimate(&body).unwrap();
        assert!(estimate.tokens > 4500 && estimate.tokens < 7500);
        assert!(meter.estimate(&vec![b'a'; 32_000]).is_none());
        meter.begin_request(body.len(), true);
        settle(
            &mut meter,
            estimate.tokens + 1,
            Some(TokenReservation {
                input: estimate,
                output_tokens: 1200,
            }),
        );
        assert!(meter.estimate(&body).is_none());
    }
}
