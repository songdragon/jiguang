use std::collections::VecDeque;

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
        // A resumed review can reuse reads following the last passing proof for this snapshot.
        let history_start = ledger
            .history
            .iter()
            .rposition(|entry| {
                entry
                    .result
                    .verification_evidence
                    .as_ref()
                    .is_some_and(|proof| {
                        proof.task_revision == ledger.task.revision
                            && proof.exit_code == Some(0)
                            && proof.before == *snapshot
                            && proof.after.as_ref() == Some(snapshot)
                    })
            })
            .map_or(ledger.history.len(), |index| index + 1);
        Ok(Self {
            snapshot: snapshot.clone(),
            diff,
            history_start,
        })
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
        };
        assert_eq!(review.diff_preview(2), ("", true));
        assert_eq!(review.diff_preview(8), ("旧", true));
        assert_eq!(review.diff_preview(64), ("旧\n+ 変更\n+ later", false));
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
