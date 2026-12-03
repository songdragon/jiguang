use std::{collections::VecDeque, ops::RangeInclusive};

use crate::{
    event::Ledger,
    model::{InputEstimateMethod, InputTokenEstimate, TokenReservation, Usage},
    ports::{Snapshot, ToolCall, ToolExecutor, WorkControl},
};

pub(crate) const DIFF_PREVIEW_BYTES: usize = 12 * 1024;
pub(super) const MIN_DIFF_PREVIEW_BYTES: usize = 1024;
pub(super) const SOURCE_PREVIEW_BYTES: usize = 2048;
pub(super) const MIN_SOURCE_PREVIEW_BYTES: usize = 512;

#[derive(Default)]
pub(crate) struct ReviewUsage {
    pending: Option<(u64, bool)>,
    samples: VecDeque<(u64, u64)>,
    closeout_sample: Option<(u64, u64, bool)>,
}

impl ReviewUsage {
    pub(crate) fn begin_run(&mut self, compatible: bool) {
        let interrupted = self.pending.take().is_some();
        if !compatible || interrupted {
            self.clear();
        }
    }

    pub(crate) fn begin_request(&mut self, bytes: usize, review: bool, closeout: bool) {
        self.pending = (review && bytes > 0).then_some((bytes as u64, closeout));
    }

    pub(crate) fn settle(
        &mut self,
        usage: Option<Usage>,
        reservation: Option<TokenReservation>,
        accepted: bool,
        output_limited: bool,
    ) {
        let Some((bytes, closeout)) = self.pending.take() else {
            return;
        };
        let Some(usage) = usage.filter(|usage| usage.input_tokens > 0) else {
            self.clear();
            return;
        };
        if reservation.is_some_and(|reservation| {
            matches!(
                reservation.input.method,
                InputEstimateMethod::ReceiptCalibrated
            ) && usage.input_tokens > reservation.input.tokens
        }) {
            self.clear();
        } else if closeout {
            if accepted
                || (output_limited
                    && reservation.is_some_and(|r| usage.output_tokens == r.output_tokens))
            {
                let repeated =
                    self.closeout_sample
                        .is_some_and(|(earlier_bytes, earlier_input, _)| {
                            bytes.abs_diff(earlier_bytes) <= 2
                                && earlier_input == usage.input_tokens
                        });
                self.closeout_sample = Some((bytes, usage.input_tokens, repeated));
            }
        } else if accepted {
            self.samples.push_back((bytes, usage.input_tokens));
            if self.samples.len() > 4 {
                self.samples.pop_front();
            }
        }
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.closeout_sample = None;
    }

    pub(super) fn estimate_closeout(&self, request: &[u8]) -> Option<InputTokenEstimate> {
        let (sample, tokens, repeated) = self.closeout_sample?;
        let bytes = request.len() as u64;
        if repeated && bytes.abs_diff(sample) <= 2 {
            // Two concordant receipts for this task, adapter and closeout shape already
            // reflect the input's language mix. Only a change in the envelope may remain.
            return Some(InputTokenEstimate {
                tokens: tokens
                    .saturating_add(bytes.div_ceil(64))
                    .saturating_add(256),
                method: InputEstimateMethod::ReceiptCalibrated,
            });
        }
        if bytes.abs_diff(sample) > sample.div_ceil(8) {
            return None;
        }
        Some(conservative_estimate(
            request,
            tokens.saturating_mul(bytes).div_ceil(sample),
        ))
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
        Some(conservative_estimate(request, highest))
    }
}

fn conservative_estimate(request: &[u8], measured_projection: u64) -> InputTokenEstimate {
    let non_ascii = request.iter().filter(|byte| !byte.is_ascii()).count() as u64;
    InputTokenEstimate {
        tokens: measured_projection
            .saturating_add((request.len() as u64).div_ceil(8))
            .saturating_add(non_ascii)
            .saturating_add(512),
        method: InputEstimateMethod::ReceiptCalibrated,
    }
}

pub(crate) struct ContractReview {
    pub(super) snapshot: Snapshot,
    diff: String,
    pub(crate) history_start: usize,
    changed_ranges: Vec<(String, RangeInclusive<usize>)>,
    pub(crate) verified_review_delta: Option<serde_json::Value>,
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
        let verified_review_delta = verified_review_delta(ledger, snapshot, history_start, &diff);
        Ok(Self {
            snapshot: snapshot.clone(),
            changed_ranges: changed_ranges(&diff),
            diff,
            history_start,
            verified_review_delta,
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

    pub(crate) fn omitted_file_diff(&self, path: &str, preview_bytes: usize) -> Option<&str> {
        let marker = format!("\n+++ b/{path}\n");
        let (_, body) = self.diff.split_once(&marker)?;
        let body_start = self.diff.len() - body.len();
        let file = body.split("\ndiff --git ").next()?;
        let omitted = file.get(preview_bytes.saturating_sub(body_start)..)?;
        let omitted = omitted.trim_start_matches('\n');
        (!omitted.is_empty()).then_some(omitted)
    }

    pub(super) fn read_omitted_regression(
        &self,
        ledger: &Ledger,
        remaining_tools: u64,
    ) -> Option<ToolCall> {
        let (prefix, truncated) = self.diff_preview(DIFF_PREVIEW_BYTES);
        if !truncated || remaining_tools <= ledger.task.acceptance_criteria.len() as u64 + 1 {
            return None;
        }
        let path = ledger
            .task
            .acceptance_criteria
            .iter()
            .filter_map(|check| check.after_write.as_deref())
            .find(|path| {
                ledger.task.names_path(std::path::Path::new(path))
                    && self.omitted_file_diff(path, prefix.len()).is_some()
            })?;
        let (_, range) = self
            .changed_ranges
            .iter()
            .rfind(|(candidate, _)| candidate == path)?;
        let end = *range.end();
        let read = ToolCall::ReadFile {
            path: path.to_owned(),
            start_line: Some(end.saturating_sub(55).max(*range.start())),
            end_line: Some(end),
        };
        (!ledger.history[self.history_start..]
            .iter()
            .any(|entry| entry.intent.call == read))
        .then_some(read)
    }
}

fn verified_review_delta(
    ledger: &Ledger,
    snapshot: &Snapshot,
    history_start: usize,
    diff: &str,
) -> Option<serde_json::Value> {
    let index = ledger.last_review_edit?;
    if index + 1 != history_start {
        return None;
    }
    let edit = ledger.history.get(index)?;
    let first_proof = ledger.history[history_start..]
        .iter()
        .find_map(|entry| entry.result.verification_evidence.as_deref())?;
    if first_proof.before != *snapshot
        || first_proof.after.as_ref() != Some(snapshot)
        || first_proof.task_revision != ledger.task.revision
    {
        return None;
    }
    let delta = match &edit.intent.call {
        ToolCall::EditFile { path, edits, .. } => {
            let mut delta = serde_json::json!({"path": path, "edits": edits});
            if let Some(source) = edits
                .last()
                .and_then(|edit| following_checked_source(diff, path, &edit.new))
            {
                let mut with_context = delta.clone();
                with_context["following_checked_source"] = serde_json::json!(source);
                if with_context.to_string().len() <= 2048 {
                    delta = with_context;
                }
            }
            delta
        }
        _ => return None,
    };
    (delta.to_string().len() <= 2048).then_some(delta)
}

fn following_checked_source(diff: &str, path: &str, replacement: &str) -> Option<String> {
    if replacement.is_empty() {
        return None;
    }
    let header = format!("+++ b/{path}");
    let section = diff.split("\ndiff --git ").find(|section| {
        section
            .lines()
            .take_while(|line| !line.starts_with("@@ "))
            .any(|line| line == header)
    })?;
    section.split("\n@@ ").skip(1).find_map(|hunk| {
        let current = hunk
            .lines()
            .skip(1)
            .filter_map(|line| line.strip_prefix('+').or_else(|| line.strip_prefix(' ')))
            .collect::<Vec<_>>()
            .join("\n");
        let (_, next) = current.split_once(replacement)?;
        let next = next
            .trim_start_matches('\n')
            .lines()
            .take(12)
            .collect::<Vec<_>>()
            .join("\n");
        (!next.is_empty()).then_some(next)
    })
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
            verified_review_delta: None,
        };
        assert_eq!(review.diff_preview(2), ("", true));
        assert_eq!(review.diff_preview(8), ("旧", true));
        assert_eq!(review.diff_preview(64), ("旧\n+ 変更\n+ later", false));
    }

    #[test]
    fn truncated_review_can_recover_only_the_omitted_registered_test_diff() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n+implementation\ndiff --git a/tests/pages.rs b/tests/pages.rs\n+++ b/tests/pages.rs\n@@ -0,0 +1,2 @@\n+前半\n+assert!(ready);\ndiff --git a/other.rs b/other.rs\n+++ b/other.rs\n+unrelated";
        let review = ContractReview {
            snapshot: Snapshot {
                fingerprint: "fixture".into(),
                head: None,
            },
            diff: diff.into(),
            history_start: 0,
            changed_ranges: Vec::new(),
            verified_review_delta: None,
        };
        let seen = diff.find("+assert!").unwrap();
        assert_eq!(
            review.omitted_file_diff("tests/pages.rs", seen),
            Some("+assert!(ready);")
        );
        assert!(
            review
                .omitted_file_diff("tests/pages.rs", diff.len())
                .is_none()
        );
        assert!(review.omitted_file_diff("tests/absent.rs", seen).is_none());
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
    fn review_delta_reuses_the_following_checked_source_without_the_old_side() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n-old\n+let start = next;\n while !text.is_char_boundary(start) {\n     start += 1;";
        assert_eq!(
            following_checked_source(diff, "src/lib.rs", "let start = next;").as_deref(),
            Some("while !text.is_char_boundary(start) {\n    start += 1;")
        );
        assert!(following_checked_source(diff, "src/other.rs", "let start = next;").is_none());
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
                false,
            );
        };
        let body = vec![b'a'; 18_000];
        meter.begin_request(20_508, true, false);
        settle(&mut meter, 4625, None);
        assert!(meter.estimate(&body).is_none());
        meter.begin_run(true);
        meter.begin_request(17_265, true, false);
        settle(&mut meter, 3879, None);
        let estimate = meter.estimate(&body).unwrap();
        assert!(estimate.tokens > 4500 && estimate.tokens < 7500);
        assert!(meter.estimate(&vec![b'a'; 32_000]).is_none());
        meter.begin_request(body.len(), true, false);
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

    #[test]
    fn a_metered_output_limit_teaches_only_the_closeout_projection() {
        let mut meter = ReviewUsage::default();
        let reservation = TokenReservation {
            input: InputTokenEstimate {
                tokens: 6142,
                method: InputEstimateMethod::EncodedBytes,
            },
            output_tokens: 407,
        };
        let input = vec![b'a'; 6014];
        meter.begin_request(input.len(), true, true);
        meter.settle(
            Some(Usage {
                input_tokens: 1379,
                output_tokens: 407,
            }),
            Some(reservation),
            false,
            true,
        );
        meter.begin_run(true);
        assert!(meter.estimate(&input).is_none());
        assert_eq!(meter.estimate_closeout(&input).unwrap().tokens, 2643);
        assert!(meter.estimate_closeout(&vec![b'a'; 8000]).is_none());
        meter.begin_request(input.len(), true, true);
        meter.settle(
            Some(Usage {
                input_tokens: 1379,
                output_tokens: 407,
            }),
            Some(reservation),
            false,
            true,
        );
        assert_eq!(meter.estimate_closeout(&input).unwrap().tokens, 1729);
        meter.begin_run(false);
        assert!(meter.estimate_closeout(&input).is_none());
    }
}
