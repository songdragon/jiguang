//! Evaluate finish proposals against the currently verified workspace.

use super::*;

pub(super) enum FinishDecision {
    Continue(String),
    End((RunOutcome, String)),
}

impl FinishDecision {
    fn end(outcome: RunOutcome, message: impl Into<String>) -> Self {
        Self::End((outcome, message.into()))
    }

    fn again(message: &str) -> Self {
        Self::Continue(message.into())
    }
}

pub(super) struct CompletionAttempt<'a> {
    pub(super) verified_resume: bool,
    pub(super) review_snapshot: Option<&'a Snapshot>,
    pub(super) retries: &'a mut completion::CloseoutRetries,
}

impl CompletionAttempt<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn evaluate(
        self,
        ledger: &mut Ledger,
        store: &mut impl EventStore,
        tools: &mut impl ToolExecutor,
        run: &Run,
        control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
        work: &WorkControl,
        message: String,
    ) -> Result<FinishDecision, String> {
        let snapshot = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(FinishDecision::end(RunOutcome::Blocked, error)),
        };
        if self.verified_resume && snapshot != run.baseline {
            return Ok(FinishDecision::end(
                RunOutcome::Blocked,
                "The workspace changed during resumed closeout.",
            ));
        }
        if self
            .review_snapshot
            .is_some_and(|review| *review != snapshot)
        {
            return Ok(FinishDecision::end(
                RunOutcome::Blocked,
                "Workspace changed during contract review.",
            ));
        }
        let snapshot =
            match verify_triggered_closeout(ledger, store, tools, run, control, work, snapshot)
                .await?
            {
                Ok(snapshot) => snapshot,
                Err(outcome) => return Ok(FinishDecision::End(outcome)),
            };
        self.evaluate_evidence(ledger, store, run, snapshot, message, &mut control.on_event)
    }

    fn evaluate_evidence(
        self,
        ledger: &mut Ledger,
        store: &mut impl EventStore,
        run: &Run,
        snapshot: Snapshot,
        message: String,
        observe: &mut impl FnMut(&Envelope),
    ) -> Result<FinishDecision, String> {
        // Triggered checks can settle on a newer snapshot than the model saw.
        if run.profile.uses_solution() && solution::delivery_pending(ledger, &snapshot, run.profile)
        {
            return Ok(FinishDecision::again(
                "Completion deferred. The accepted solution still needs proof on the current workspace. Use any new failed checks to continue.",
            ));
        }
        let gaps = completion::gaps(&ledger.task, &ledger.history, &snapshot);
        if gaps.is_empty() && !self.verified_resume && ledger.unresolved_edit() {
            let reason = "A source edit failed without a confirmed repair. Passing checks alone cannot prove the requested change. Read the current target, apply the corrected edit and verify again.";
            return Ok(
                if ledger.run_attempts < run.budget.steps && self.retries.allow_feedback(1) {
                    FinishDecision::again(reason)
                } else {
                    FinishDecision::end(RunOutcome::Blocked, reason)
                },
            );
        }
        let missing: Vec<_> = gaps
            .iter()
            .map(|check| check.criterion_id.clone())
            .collect();
        ledger.record(
            store,
            Event::CompletionEvaluated {
                snapshot,
                missing: missing.clone(),
                missing_checks: gaps.clone(),
                candidate: message.clone(),
            },
            observe,
        )?;
        Ok(self.verdict(run, ledger.run_attempts, &gaps, message))
    }

    fn verdict(
        self,
        run: &Run,
        attempts: u64,
        gaps: &[completion::MissingCheck],
        message: String,
    ) -> FinishDecision {
        if gaps.is_empty() && (!run.review_before_completion || self.review_snapshot.is_some()) {
            return FinishDecision::End((RunOutcome::Completed, message));
        }
        if gaps.is_empty() {
            return FinishDecision::again(
                "Passing checks are current. Review the task contract on the resulting workspace before finishing.",
            );
        }
        let explanation = gaps
            .iter()
            .map(|check| format!("{} ({})", check.criterion_id, check.reason))
            .collect::<Vec<_>>()
            .join(", ");
        if attempts == run.budget.steps || !self.retries.allow_feedback(gaps.len()) {
            return FinishDecision::end(
                RunOutcome::Blocked,
                format!(
                    "Completion requires passing checks: {}. Model reported: {message}",
                    explanation
                ),
            );
        }
        FinishDecision::Continue(format!(
            "Completion rejected. Checks still required: {explanation}. Use current failure evidence to repair before rechecking. Run verify for checks that are missing or stale."
        ))
    }
}

pub(super) async fn verify_triggered_closeout(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    mut snapshot: Snapshot,
) -> Result<Result<Snapshot, (RunOutcome, String)>, String> {
    if !ledger
        .task
        .acceptance_criteria
        .iter()
        .any(|criterion| criterion.after_write.is_some())
    {
        return Ok(Ok(snapshot));
    }
    let mut attempted = HashSet::new();
    while ledger.run_tools < run.budget.tools {
        let due = completion::closeout_checks(&ledger.task, ledger.revision_history(), &snapshot)
            .find_map(|check| match check {
                completion::CloseoutCheck::Verify(id)
                    if ledger
                        .task
                        .criterion(id)
                        .is_some_and(|criterion| criterion.after_write.is_some())
                        && !attempted.contains(id)
                        && (!run.profile.uses_solution()
                            || !solution::defers_triggered_check(ledger, &snapshot, id)) =>
                {
                    Some(id.to_owned())
                }
                _ => None,
            });
        let Some(criterion_id) = due else { break };
        attempted.insert(criterion_id.clone());
        queue_runtime_tool(
            ledger,
            store,
            ToolCall::Verify { criterion_id },
            &mut control.on_event,
        )?;
        if let Some(outcome) =
            execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
        {
            return Ok(Err(outcome));
        }
        snapshot = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err((RunOutcome::Blocked, error))),
        };
    }
    Ok(Ok(snapshot))
}
