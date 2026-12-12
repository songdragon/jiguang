use std::{
    collections::{BTreeSet, VecDeque},
    ops::RangeInclusive,
    path::{Component, Path},
};

use crate::{
    completion,
    context::SourceView,
    event::{Event, Ledger},
    model::{
        InputEstimateMethod, InputTokenEstimate, ModelError, ModelErrorKind, ModelReply, ModelTurn,
        TokenReservation, Usage,
    },
    ports::{Snapshot, ToolCall, ToolExchange, ToolExecutor, WorkControl},
    task::{AcceptanceCriterion, Task},
};

pub(crate) const DIFF_PREVIEW_BYTES: usize = 12 * 1024;
pub(super) const MIN_DIFF_PREVIEW_BYTES: usize = 1024;
pub(crate) const SOURCE_PREVIEW_BYTES: usize = 2048;
pub(super) const MIN_SOURCE_PREVIEW_BYTES: usize = 512;
const SCOPED_TEST_READ_LINES: usize = 400;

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
                uncertainty_tokens: 0,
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
        uncertainty_tokens: 0,
    }
}

pub(crate) struct ContractReview {
    pub(super) snapshot: Snapshot,
    diff: String,
    pub(crate) history_start: usize,
    changed_ranges: Vec<(String, RangeInclusive<usize>)>,
    pub(crate) unmodified_named_path: Option<String>,
    pub(crate) verified_review_delta: Option<serde_json::Value>,
    pub(crate) prior_finding: Option<String>,
    support_scopes: Vec<ToolCall>,
}

pub(crate) struct RetainedReviewEvidence {
    pub(crate) changed_lines: String,
    pub(crate) references: Vec<String>,
}

pub(crate) struct ReviewFinding {
    pub(crate) snapshot: Snapshot,
    pub(crate) criterion_id: String,
    pub(crate) message: String,
    pub(crate) history_start: usize,
    pub(crate) edited: bool,
    pub(crate) externally_reported: bool,
}

impl ReviewFinding {
    pub(crate) fn path<'a>(&self, task: &'a Task) -> Option<&'a str> {
        task.criterion(&self.criterion_id)?.after_write.as_deref()
    }
}

pub(super) struct ReviewRepair<'a> {
    pub(super) finding: &'a ReviewFinding,
    pub(super) path: &'a str,
}

impl ReviewRepair<'_> {
    pub(super) fn observation<'a>(
        &self,
        history: &'a [ToolExchange],
    ) -> Option<(usize, &'a ToolExchange)> {
        history.iter().enumerate().skip(self.finding.history_start).rev()
            .take_while(|(_, entry)| !entry.may_change_workspace())
            .find(|(_, entry)| matches!(&entry.intent.call, ToolCall::ReadFile { path, .. } if path == self.path))
    }

    pub(super) fn read(&self) -> ToolCall {
        ToolCall::ReadFile {
            path: self.path.into(),
            start_line: None,
            end_line: Some(SCOPED_TEST_READ_LINES),
        }
    }

    pub(super) fn support_paths(&self, task: &Task, history: &[ToolExchange]) -> Vec<String> {
        let directory = Path::new(self.path).parent();
        let mut paths = task.named_files();
        paths.retain(|path| path != self.path);
        paths.extend(history.iter().filter_map(|entry| {
            let ToolCall::ReadFile { path, .. } = &entry.intent.call else {
                return None;
            };
            (path != self.path
                && entry.file_version().is_some()
                && Path::new(path).parent() == directory)
                .then(|| path.clone())
        }));
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    pub(super) fn support_reads<'a>(
        &self,
        history: &'a [ToolExchange],
    ) -> impl Iterator<Item = (usize, &'a ToolExchange)> {
        history.iter().enumerate().skip(self.finding.history_start).rev()
            .take_while(|(_, entry)| !entry.may_change_workspace())
            .filter(|(_, entry)| matches!(&entry.intent.call, ToolCall::ReadFile { path, .. } if path != self.path))
    }

    pub(super) fn validate_reply(reply: &ModelReply) -> Result<(), ModelError> {
        match &reply.turn {
            ModelTurn::Tool(_) | ModelTurn::NeedsInput { .. } => Ok(()),
            ModelTurn::ToolBatch { calls } if calls.len() == 1 => Ok(()),
            ModelTurn::ToolBatch { calls } if calls.len() == 2
                && calls.iter().all(|request| matches!(request.call, ToolCall::ReadFile { .. })) => Ok(()),
            _ => Err(ModelError {
                kind: ModelErrorKind::InvalidOutput,
                message: "Submit one edit_file call, a separate batch of at most two offered reads, or request missing information.".into(),
                usage: reply.usage,
                retry_after_ms: None,
            }),
        }
    }
}

impl<'a> ReviewRepair<'a> {
    pub(super) fn for_workspace(ledger: &'a Ledger, workspace: &Snapshot) -> Option<Self> {
        let finding = ledger
            .review_finding
            .as_ref()
            .filter(|finding| !finding.edited && finding.snapshot == *workspace)?;
        Some(Self {
            finding,
            path: finding.path(&ledger.task)?,
        })
    }
}

pub(crate) struct RegressionAssertion<'a> {
    pub(crate) path: &'a str,
    pub(crate) version: usize,
    pub(crate) line: usize,
    pub(crate) assertion: &'a str,
    pub(crate) source: &'a str,
    pub(crate) setup: Option<&'a str>,
}

impl RegressionAssertion<'_> {
    pub(super) fn validate(&self, turn: &mut ModelTurn) -> Result<(), &'static str> {
        if matches!(turn, ModelTurn::NeedsInput { .. }) {
            return Ok(());
        }
        let Some([proposal]) = turn.tool_requests_mut() else {
            return Err("Repair the observed self-negating regression assertion before finishing.");
        };
        match &proposal.call {
            ToolCall::EditFile {
                path,
                version_id,
                edits,
            } if path == self.path
                && *version_id == self.version
                && edits.iter().any(|edit| {
                    edit.old.contains(self.assertion) && !edit.new.contains(self.assertion)
                }) =>
            {
                Ok(())
            }
            _ => Err(
                "Use the observed file version and replace the indicated regression assertion in one edit_file call.",
            ),
        }
    }
}

impl ContractReview {
    pub(super) fn request_repair(
        &self,
        task: &Task,
        criterion_id: &str,
        message: &str,
    ) -> Option<Event> {
        (!message.trim().is_empty()
            && self
                .repairable_regressions(task)
                .any(|check| check.id == criterion_id))
        .then(|| Event::ReviewRepairRequested {
            snapshot: self.snapshot.clone(),
            criterion_id: criterion_id.into(),
            message: message.into(),
        })
    }

    pub(crate) fn repairable_regressions<'a>(
        &'a self,
        task: &'a Task,
    ) -> impl Iterator<Item = &'a AcceptanceCriterion> {
        task.acceptance_criteria.iter().filter(|check| {
            check.after_write.as_deref().is_some_and(|path| {
                task.names_path(Path::new(path))
                    && self
                        .changed_ranges
                        .iter()
                        .any(|(changed, _)| changed == path)
            })
        })
    }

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
        let prior_finding = ledger
            .review_finding
            .as_ref()
            .map(|finding| finding.message.clone());
        let mut verified_review_delta =
            verified_review_delta(ledger, snapshot, history_start, &diff);
        if let (Some(delta), Some(finding)) = (&mut verified_review_delta, &prior_finding) {
            delta["prior_review_finding"] = serde_json::json!(finding);
        }
        Ok(Self {
            snapshot: snapshot.clone(),
            changed_ranges: changed_ranges(&diff),
            unmodified_named_path: unmodified_named_path(&ledger.task, &diff).map(str::to_owned),
            support_scopes: review_support_scopes(ledger).unwrap_or_default(),
            diff,
            history_start,
            verified_review_delta,
            prior_finding,
        })
    }

    pub(super) fn retained_evidence(
        &self,
        history: &[ToolExchange],
    ) -> Option<RetainedReviewEvidence> {
        if self.support_scopes.is_empty() {
            return None;
        }

        // The diff is cached by snapshot, but the reviewer can keep reading within that snapshot.
        // Select the latest complete matching reads after the last possible mutation.
        let observations = history
            .iter()
            .enumerate()
            .skip(self.history_start)
            .rev()
            .take_while(|(_, entry)| !entry.may_change_workspace());
        let references = self
            .support_scopes
            .iter()
            .map(|call| {
                let (index, entry) = observations
                    .clone()
                    .find(|(_, entry)| entry.intent.call == *call)?;
                if entry.result.output.ends_with("\n[preview truncated]") {
                    return None;
                }
                Some(SourceView::from_read(index, entry)?.edit_source_text())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(RetainedReviewEvidence {
            changed_lines: changed_lines_for_review(&self.diff)?,
            references,
        })
    }

    pub(super) fn can_review_all_changed_lines(&self) -> bool {
        if self.unmodified_named_path.is_some() || self.changed_ranges.is_empty() {
            return false;
        }
        let covered: BTreeSet<_> = self
            .changed_ranges
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        complete_status_paths(&self.diff).is_some_and(|paths| paths == covered)
    }

    pub(super) fn complete_changed_lines(&self) -> Option<RetainedReviewEvidence> {
        self.can_review_all_changed_lines().then_some(())?;
        Some(RetainedReviewEvidence {
            changed_lines: changed_lines_for_review(&self.diff)?,
            references: Vec::new(),
        })
    }

    pub(super) fn inspect_unmodified_named_path(
        &self,
        history: &[ToolExchange],
        remaining_tools: u64,
        checks: usize,
    ) -> Option<ToolCall> {
        let path = self.unmodified_named_path.as_ref()?;
        if remaining_tools <= checks as u64 + 1 {
            return None;
        }
        let observed = history
            .get(self.history_start..)?
            .iter()
            .any(|entry| self.is_unmodified_named_read(entry));
        (!observed).then(|| ToolCall::ReadFile {
            path: path.clone(),
            start_line: Some(1),
            end_line: Some(80),
        })
    }

    pub(crate) fn is_unmodified_named_read(&self, entry: &ToolExchange) -> bool {
        matches!(&entry.intent.call, ToolCall::ReadFile { path, .. }
            if self.unmodified_named_path.as_ref() == Some(path))
    }

    pub(super) fn validate_named_review(&self, turn: &mut ModelTurn) -> Result<(), &'static str> {
        let Some(calls) = turn.tool_requests_mut() else {
            return Ok(());
        };
        let path = self.unmodified_named_path.as_deref();
        let valid = match calls {
            [proposal] => match &proposal.call {
                ToolCall::ReadFile {
                    path: file,
                    start_line: Some(start),
                    end_line: Some(end),
                } => {
                    path == Some(file.as_str())
                        && *start > 0
                        && end.checked_sub(*start).is_some_and(|count| count < 80)
                }
                ToolCall::EditFile { path: file, .. } => path == Some(file.as_str()),
                _ => false,
            },
            _ => false,
        };
        valid.then_some(()).ok_or(
            "Use one edit_file for the indicated file, or read one missing range of up to 80 lines in that file.",
        )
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

    pub(crate) fn has_complete_text_diff(&self) -> bool {
        !self.changed_ranges.is_empty() && complete_status_paths(&self.diff).is_some()
    }

    pub(crate) fn implementation_hunk(&self, task: &Task) -> Option<(&str, &str)> {
        let (path, range) = self
            .changed_ranges
            .iter()
            .filter(|(path, _)| {
                task.names_path(Path::new(path))
                    && !task
                        .acceptance_criteria
                        .iter()
                        .any(|check| check.after_write.as_deref() == Some(path.as_str()))
            })
            .max_by_key(|(_, range)| range.end() - range.start())?;
        let file = self.omitted_file_diff(path, 0)?;
        let start = file.match_indices("@@ -").find_map(|(offset, _)| {
            if offset > 0 && file.as_bytes()[offset - 1] != b'\n' {
                return None;
            }
            let header = file[offset..].lines().next()?;
            (new_range(header).as_ref() == Some(range)).then_some(offset)
        })?;
        let hunk = &file[start..];
        Some((
            path,
            hunk.split_once("\n@@ -").map_or(hunk, |(body, _)| body),
        ))
    }

    pub(crate) fn regression_diff(&self, task: &Task) -> Option<(&str, &str)> {
        task.acceptance_criteria
            .iter()
            .filter_map(|check| check.after_write.as_deref())
            .filter(|path| task.names_path(Path::new(path)))
            .find_map(|path| {
                let (path, _) = self
                    .changed_ranges
                    .iter()
                    .find(|(changed, _)| changed == path)?;
                let file = self.omitted_file_diff(path, 0)?;
                let observed_test = file
                    .split("\n+#[test]")
                    .skip(1)
                    .max_by_key(|test| test.len());
                Some((path.as_str(), observed_test.unwrap_or(file)))
            })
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
        let (_, observations) = self.verified_regression_history(&ledger.task, &ledger.history)?;
        (!observations.iter().any(|entry| entry.intent.call == read)).then_some(read)
    }

    fn verified_regression_history<'a>(
        &self,
        task: &Task,
        history: &'a [ToolExchange],
    ) -> Option<(usize, &'a [ToolExchange])> {
        let after_mutation = history.get(self.history_start..)?;
        let verified = after_mutation.iter().position(|entry| {
            let ToolCall::Verify { criterion_id } = &entry.intent.call else {
                return false;
            };
            task.criterion(criterion_id).is_some_and(|check| {
                completion::assess_receipt(check, task.revision, entry, &self.snapshot, false)
                    .is_ok()
            })
        })?;
        Some((
            self.history_start + verified + 1,
            &after_mutation[verified + 1..],
        ))
    }

    pub(crate) fn regression_assertion<'a>(
        &self,
        task: &Task,
        history: &'a [ToolExchange],
    ) -> Option<RegressionAssertion<'a>> {
        let (start, observations) = self.verified_regression_history(task, history)?;
        for (index, entry) in observations.iter().enumerate().rev() {
            let Some((path, digest, source)) = regression_read(entry) else {
                continue;
            };
            if !task
                .acceptance_criteria
                .iter()
                .any(|check| check.after_write.as_deref() == Some(path))
                || !task.names_path(std::path::Path::new(path))
            {
                continue;
            }
            let Some((line, assertion)) = source.lines().find_map(self_negating_assertion) else {
                continue;
            };
            let setup = observations
                .iter()
                .rev()
                .filter_map(regression_read)
                .find_map(|(seen, hash, source)| {
                    (seen == path && hash == digest && source.starts_with("1 | ")).then_some(source)
                });
            return Some(RegressionAssertion {
                path,
                version: start + index + 1,
                line,
                assertion,
                source,
                setup,
            });
        }
        None
    }

    pub(super) fn read_regression_setup(
        &self,
        ledger: &Ledger,
        remaining_tools: u64,
    ) -> Option<ToolCall> {
        if remaining_tools <= ledger.task.acceptance_criteria.len() as u64 + 1 {
            return None;
        }
        let assertion = self.regression_assertion(&ledger.task, &ledger.history)?;
        let read = ToolCall::ReadFile {
            path: assertion.path.into(),
            start_line: Some(1),
            end_line: Some(85),
        };
        let (_, observations) = self.verified_regression_history(&ledger.task, &ledger.history)?;
        (assertion.setup.is_none() && !observations.iter().any(|entry| entry.intent.call == read))
            .then_some(read)
    }
}

fn regression_read(entry: &ToolExchange) -> Option<(&str, &str, &str)> {
    let ToolCall::ReadFile { .. } = entry.intent.call else {
        return None;
    };
    let (path, digest) = entry.file_version()?;
    let (_, source) = entry.result.output.split_once('\n')?;
    Some((path, digest, source))
}

fn self_negating_assertion(row: &str) -> Option<(usize, &str)> {
    let (line, code) = row.split_once(" | ")?;
    let statement = code.trim();
    let expression = statement.strip_prefix("assert!(")?.strip_suffix(");")?;
    let (left, right) = expression.split_once(" || !")?;
    // Limit this signal to two identical unparenthesized fixture expressions.
    (!left.is_empty() && left == right && !left.contains(" || "))
        .then_some((line.parse().ok()?, statement))
}

fn review_support_scopes(ledger: &Ledger) -> Option<Vec<ToolCall>> {
    let finding = ledger
        .review_finding
        .as_ref()
        .filter(|finding| finding.edited)?;
    let index = ledger.last_review_edit?;
    let repair = ReviewRepair {
        finding,
        path: finding.path(&ledger.task)?,
    };
    let mut scopes = Vec::new();
    for (index, entry) in repair.support_reads(ledger.history.get(..index)?) {
        if SourceView::from_read(index, entry).is_some() && !scopes.contains(&entry.intent.call) {
            scopes.push(entry.intent.call.clone());
        }
        if scopes.len() == 2 {
            break;
        }
    }
    Some(scopes)
}

fn changed_lines_for_review(diff: &str) -> Option<String> {
    complete_status_paths(diff)?;
    let mut inside_hunk = false;
    Some(
        diff.split_inclusive('\n')
            .filter(|line| {
                if line.starts_with("diff --git ") {
                    inside_hunk = false;
                } else if line.starts_with("@@ ") {
                    inside_hunk = true;
                }
                !(inside_hunk && line.starts_with(' '))
            })
            .collect(),
    )
}

fn verified_review_delta(
    ledger: &Ledger,
    snapshot: &Snapshot,
    history_start: usize,
    diff: &str,
) -> Option<serde_json::Value> {
    let index = ledger.last_review_edit?;
    let unchanged_format = index + 2 == history_start
        && ledger
            .review_finding
            .as_ref()
            .is_some_and(|finding| finding.edited && !finding.externally_reported)
        && ledger
            .unchanged_review_format
            .as_ref()
            .is_some_and(|(format_index, after)| *format_index == index + 1 && after == snapshot);
    if index + 1 != history_start && !unchanged_format {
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
            if unchanged_format {
                delta["format_verified_unchanged"] = serde_json::json!(true);
            }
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

fn unmodified_named_path<'a>(task: &'a Task, report: &str) -> Option<&'a str> {
    let changed = complete_status_paths(report)?;
    if !changed.iter().any(|path| task.names_path(Path::new(path))) {
        return None;
    }
    let unmodified = task
        .inline_references()
        .filter(|reference| is_concrete_file_path(reference) && !changed.contains(reference))
        .collect::<BTreeSet<_>>();
    if unmodified.len() != 1 {
        return None;
    }
    unmodified.first().copied()
}

fn complete_status_paths(report: &str) -> Option<BTreeSet<&str>> {
    if report.ends_with("[Workspace diff was truncated during capture.]") {
        return None;
    }
    let (status, _) = report.split_once("\n\n")?;
    status.lines().map(status_path).collect()
}

fn status_path(row: &str) -> Option<&str> {
    let status = row.as_bytes().get(..3)?;
    if status[2] != b' ' || !status[..2].iter().all(|code| b" MADT?U".contains(code)) {
        return None;
    }
    let path = row.get(3..)?;
    (!path.is_empty() && !path.starts_with('"') && !path.contains(" -> ")).then_some(path)
}

fn is_concrete_file_path(reference: &str) -> bool {
    let path = Path::new(reference);
    reference.len() <= 180
        && reference.contains('/')
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-' | b'.'))
        && path.extension().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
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
    fn review_delta_survives_only_a_formatter_attested_at_the_checked_snapshot() {
        use crate::{
            event::Envelope,
            ports::{
                Effect, TextReplacement, ToolIntent, ToolResult, ToolStatus, VerificationEvidence,
            },
        };
        let task = Task {
            id: "review".into(),
            revision: 1,
            goal: "Repair the registered regression.".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let snapshot = Snapshot {
            fingerprint: "formatted".into(),
            head: None,
        };
        let mut ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            task_id: task.id.clone(),
            seq: 1,
            at_ms: 0,
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
                documents: vec![],
            },
        }])
        .unwrap();
        let observed = |call, effect| ToolExchange {
            intent: ToolIntent {
                execution_id: "tool".into(),
                batch_id: None,
                call,
                effect,
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, "observed"),
        };
        let path = "tests/check.rs";
        ledger.history = vec![
            observed(
                ToolCall::EditFile {
                    path: path.into(),
                    version_id: 1,
                    edits: vec![TextReplacement {
                        old: "old".into(),
                        new: "new".into(),
                    }],
                },
                Effect::Files(vec![]),
            ),
            observed(
                ToolCall::RunCommand {
                    argv: vec!["rustfmt".into(), path.into()],
                },
                Effect::Command,
            ),
            observed(
                ToolCall::Verify {
                    criterion_id: "regression".into(),
                },
                Effect::Command,
            ),
        ];
        ledger.history[2].result.verification_evidence = Some(Box::new(VerificationEvidence {
            task_revision: 1,
            criterion_id: "regression".into(),
            argv: vec!["test".into()],
            exit_code: Some(0),
            before: snapshot.clone(),
            after: Some(snapshot.clone()),
            no_tests_executed: false,
            cargo_test: None,
            isolated_input: None,
            legacy: false,
        }));
        ledger.last_review_edit = Some(0);
        ledger.review_finding = Some(ReviewFinding {
            snapshot: snapshot.clone(),
            criterion_id: "regression".into(),
            message: "Exercise the missing boundary.".into(),
            history_start: 0,
            edited: true,
            externally_reported: false,
        });
        assert!(verified_review_delta(&ledger, &snapshot, 2, "").is_none());
        ledger.unchanged_review_format = Some((
            1,
            Snapshot {
                fingerprint: "older".into(),
                head: None,
            },
        ));
        assert!(verified_review_delta(&ledger, &snapshot, 2, "").is_none());
        ledger.unchanged_review_format = Some((1, snapshot.clone()));
        let delta = verified_review_delta(&ledger, &snapshot, 2, "").unwrap();
        assert_eq!(delta["format_verified_unchanged"], true);
        assert_eq!(delta["edits"][0]["new"], "new");
        ledger.review_finding.as_mut().unwrap().externally_reported = true;
        assert!(verified_review_delta(&ledger, &snapshot, 2, "").is_none());
    }

    #[test]
    fn full_review_requires_an_untruncated_diff_and_readable_status() {
        let diff = concat!(
            " M src/api.rs\n\n",
            "diff --git a/src/api.rs b/src/api.rs\n+++ b/src/api.rs\n@@ -1 +1 @@\n-old();\n+new();\n",
        );
        let mut review = ContractReview {
            snapshot: Snapshot {
                fingerprint: "snapshot".into(),
                head: None,
            },
            diff: diff.into(),
            history_start: 0,
            changed_ranges: changed_ranges(diff),
            unmodified_named_path: None,
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: Vec::new(),
        };
        assert!(review.has_complete_text_diff());
        review
            .diff
            .push_str("[Workspace diff was truncated during capture.]");
        assert!(!review.has_complete_text_diff());
        review.diff = diff.replacen(" M src/api.rs", "R  old.rs -> src/api.rs", 1);
        assert!(!review.has_complete_text_diff());
    }

    #[test]
    fn compact_verdict_keeps_all_changed_lines_and_requires_every_file() {
        let diff = concat!(
            " M src/api.rs\n?? tests/api.rs\n\n",
            "diff --git a/src/api.rs b/src/api.rs\n+++ b/src/api.rs\n",
            "@@ -1,2 +1,2 @@\n same();\n-old();\n+new();\n",
            "diff --git a/tests/api.rs b/tests/api.rs\n+++ b/tests/api.rs\n",
            "@@ -0,0 +1 @@\n+assert!(api());\n",
        );
        let mut review = ContractReview {
            snapshot: Snapshot {
                fingerprint: "snapshot".into(),
                head: None,
            },
            diff: diff.into(),
            history_start: 0,
            changed_ranges: changed_ranges(diff),
            unmodified_named_path: None,
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: Vec::new(),
        };
        let evidence = review.complete_changed_lines().unwrap();
        assert!(evidence.references.is_empty());
        assert!(evidence.changed_lines.contains("-old();\n+new();\n"));
        assert!(evidence.changed_lines.contains("+assert!(api());"));
        assert!(!evidence.changed_lines.contains("same();"));

        review.unmodified_named_path = Some("src/contract.rs".into());
        assert!(review.complete_changed_lines().is_none());
        review.unmodified_named_path = None;
        review.changed_ranges.pop();
        assert!(review.complete_changed_lines().is_none());
    }

    #[test]
    fn review_retains_current_references_and_every_changed_line() {
        use crate::ports::{Effect, FileReadDigest, ToolIntent, ToolResult, ToolStatus};

        let mut history = Vec::new();
        for (path, text) in [
            ("src/cli.rs", "old"),
            ("src/cli.rs", "fresh"),
            ("tests/cli.rs", "fixture"),
        ] {
            let mut result =
                ToolResult::new(ToolStatus::Ok, format!("{path} sha256=hash\n7 | {text}"));
            result.file_read_sha256 = Some(Box::new(FileReadDigest("hash".into())));
            history.push(ToolExchange {
                intent: ToolIntent {
                    execution_id: history.len().to_string(),
                    batch_id: None,
                    call: ToolCall::ReadFile {
                        path: path.into(),
                        start_line: Some(7),
                        end_line: Some(7),
                    },
                    effect: Effect::ReadOnly,
                    replay: None,
                },
                result,
            });
        }
        let review = ContractReview {
            snapshot: Snapshot { fingerprint: "snapshot".into(), head: None },
            diff: concat!(
                " M src/cli.rs\n M src/store.rs\n\n",
                "diff --git a/src/cli.rs b/src/cli.rs\n--- a/src/cli.rs\n+++ b/src/cli.rs\n",
                "@@ -3,3 +3,3 @@\n context\n-old cli\n+new cli\n context\n",
                "diff --git a/src/store.rs b/src/store.rs\n--- a/src/store.rs\n+++ b/src/store.rs\n",
                "@@ -8,2 +8,2 @@\n-old storage\n+new storage\n context\n",
            ).into(),
            history_start: 1,
            changed_ranges: Vec::new(),
            unmodified_named_path: None,
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: history[1..].iter().map(|entry| entry.intent.call.clone()).collect(),
        };
        assert!(review.retained_evidence(&history[..2]).is_none());
        let evidence = review.retained_evidence(&history).unwrap();
        assert_eq!(evidence.references.len(), 2);
        assert!(evidence.references[0].ends_with("\nfresh"));
        assert!(evidence.references[1].ends_with("\nfixture"));
        assert!(!evidence.changed_lines.contains(" context"));
        assert!(
            evidence
                .changed_lines
                .starts_with(" M src/cli.rs\n M src/store.rs")
        );
        assert!(
            evidence
                .changed_lines
                .contains("-old cli\n+new cli\ndiff --git a/src/store.rs")
        );
        assert!(
            evidence
                .changed_lines
                .ends_with("-old storage\n+new storage\n")
        );
        history[2].result.output.push_str("\n[preview truncated]");
        assert!(review.retained_evidence(&history).is_none());
        history[2].result.output = "uncertain".into();
        history[2].result.status = ToolStatus::Uncertain;
        assert!(review.retained_evidence(&history).is_none());
    }

    #[test]
    fn verdict_evidence_picks_named_implementation_and_registered_test() {
        let diff = concat!(
            "diff --git a/src/api.rs b/src/api.rs\n+++ b/src/api.rs\n@@ -1 +1 @@\n-call();\n+dispatch();\n",
            "diff --git a/src/store.rs b/src/store.rs\n+++ b/src/store.rs\n@@ -1 +1,3 @@\n-r();\n+filter();\n+limit();\n+collect();\n@@ -9 +11 @@\n-a();\n+b();\n",
            "diff --git a/src/foreign.rs b/src/foreign.rs\n+++ b/src/foreign.rs\n@@ -1 +1,10 @@\n+unrelated();\n",
            "diff --git a/tests/paging.rs b/tests/paging.rs\n+++ b/tests/paging.rs\n@@ -0,0 +1,20 @@\n+#[test]\n+fn filter_then_limit() {\n+    assert_eq!(page(), wanted());\n+}\n+#[test]\n+fn flags() {}\n",
        );
        let task = Task {
            id: "fixture".into(),
            revision: 1,
            goal: "Change `src/api.rs`, `src/store.rs` and `tests/paging.rs`.".into(),
            constraints: vec![],
            acceptance_criteria: vec![crate::task::AcceptanceCriterion {
                id: "regression".into(),
                requirement: "Assert filtering before paging.".into(),
                argv: vec!["check".into()],
                kind: None,
                after_write: Some("tests/paging.rs".into()),
            }],
            allowed_commands: vec![],
        };
        let review = ContractReview {
            snapshot: Snapshot {
                fingerprint: "snapshot".into(),
                head: None,
            },
            diff: diff.into(),
            history_start: 0,
            changed_ranges: changed_ranges(diff),
            unmodified_named_path: None,
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: Vec::new(),
        };
        let (path, implementation) = review.implementation_hunk(&task).unwrap();
        assert_eq!(path, "src/store.rs");
        assert!(implementation.contains("+filter();\n+limit();"));
        assert!(!implementation.contains("+b();"));
        let (path, regression) = review.regression_diff(&task).unwrap();
        assert_eq!(path, "tests/paging.rs");
        assert!(regression.contains("assert_eq!(page(), wanted());"));
        assert!(!regression.contains("fn flags()"));
    }

    #[test]
    fn review_focus_needs_one_concrete_named_path_outside_a_complete_status() {
        let mut task = Task {
            id: "review".into(),
            revision: 1,
            goal: "Update `src/{client,local}.rs` and `tests/integration.rs`. Check `docs/contract.md`.".into(),
            constraints: vec!["See `../README.md`, `src/thing()` and `cargo test`.".into()],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let status =
            " M src/local.rs\n?? tests/integration.rs\n\ndiff --git a/src/local.rs b/src/local.rs";
        assert_eq!(
            unmodified_named_path(&task, status),
            Some("docs/contract.md")
        );
        assert_eq!(unmodified_named_path(&task, " M unrelated.rs\n\n"), None);
        assert_eq!(
            unmodified_named_path(
                &task,
                " M src/local.rs\nR  docs/contract.md -> docs/archived.md\n\n"
            ),
            None
        );
        assert_eq!(
            unmodified_named_path(
                &task,
                &format!("{status}\n[Workspace diff was truncated during capture.]")
            ),
            None
        );
        task.constraints.push("See `src/other.rs`.".into());
        assert!(unmodified_named_path(&task, status).is_none());
    }

    #[test]
    fn compact_review_accepts_only_bounded_tools_for_the_observed_file() {
        use crate::model::ToolRequest;
        let review = ContractReview {
            snapshot: Snapshot {
                fingerprint: "current".into(),
                head: None,
            },
            diff: String::new(),
            history_start: 0,
            changed_ranges: Vec::new(),
            unmodified_named_path: Some("src/description.rs".into()),
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: Vec::new(),
        };
        let read = |file: &str, end_line| {
            ModelTurn::Tool(ToolRequest {
                call: ToolCall::ReadFile {
                    path: file.into(),
                    start_line: Some(1),
                    end_line,
                },
                provider_call: None,
            })
        };
        assert!(
            review
                .validate_named_review(&mut read("src/description.rs", Some(80)))
                .is_ok()
        );
        assert!(
            review
                .validate_named_review(&mut read("src/description.rs", Some(81)))
                .is_err()
        );
        assert!(
            review
                .validate_named_review(&mut read("src/description.rs", None))
                .is_err()
        );
        assert!(
            review
                .validate_named_review(&mut read("src/unrelated.rs", Some(20)))
                .is_err()
        );
    }

    #[test]
    fn self_negating_assertion_requires_identical_operands_and_a_complete_line() {
        assert_eq!(
            self_negating_assertion("30 |     assert!(fixture.exists() || !fixture.exists());"),
            Some((30, "assert!(fixture.exists() || !fixture.exists());"))
        );
        assert!(self_negating_assertion("30 |     assert!(left || !right);").is_none());
        assert!(self_negating_assertion("30 |     assert!(already_valid);").is_none());
        assert!(self_negating_assertion("30 |     assert!(left || !left").is_none());
    }

    #[test]
    fn assertion_review_requires_replacement_on_the_observed_version() {
        use crate::{model::ToolRequest, ports::TextReplacement};
        let finding = RegressionAssertion {
            path: "tests/events.rs",
            version: 2,
            line: 30,
            assertion: "assert!(flag || !flag);",
            source: "30 |     assert!(flag || !flag);",
            setup: None,
        };
        let mut finish = ModelTurn::Finish {
            message: "done".into(),
        };
        assert!(
            finding
                .validate(&mut finish)
                .unwrap_err()
                .contains("before finishing")
        );
        let replacement = |version_id| {
            ModelTurn::Tool(ToolRequest {
                call: ToolCall::EditFile {
                    path: finding.path.into(),
                    version_id,
                    edits: vec![TextReplacement {
                        old: finding.assertion.into(),
                        new: "assert_ne!(first_state, second_state);".into(),
                    }],
                },
                provider_call: None,
            })
        };
        assert!(finding.validate(&mut replacement(1)).is_err());
        assert!(finding.validate(&mut replacement(2)).is_ok());
    }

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
            unmodified_named_path: None,
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: Vec::new(),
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
            unmodified_named_path: None,
            verified_review_delta: None,
            prior_finding: None,
            support_scopes: Vec::new(),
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
                uncertainty_tokens: 0,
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
