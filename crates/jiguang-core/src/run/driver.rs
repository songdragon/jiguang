//! One worktree owner drives local actions, model exchanges, then verification.
//! Only the ledger is durable. This state is discarded at the next Run.
use super::*;
use crate::context::PresentedReads;
use crate::model::{TokenReservation, Usage};
use crate::tool_specs::ToolSpec;
mod dispatch;
mod exchange;
mod prepare;

type Outcome = (RunOutcome, String);
type Step = Result<Option<Outcome>, String>;
type Reply = Result<(ModelReply, bool), ModelError>;

struct Driver<'a, 'c, S, M, T, E, F> {
    ledger: &'a mut Ledger,
    store: &'a mut S,
    run: &'a Run,
    model: &'a mut M,
    tools: &'a mut T,
    control: &'a mut RunControl<'c, E, F>,
    work: &'a WorkControl,
    scope: ReplayScope<'a>,
    project_instructions: Option<String>,
    model_tools: Vec<ToolSpec>,
    refresh_recovered_solution: bool,
    verified_resume: bool,
    try_resumed_closeout: bool,
    recovery: Recovery,
    review: Option<ContractReview>,
    progress: Progress,
    retries: Retries,
    inputs: Inputs,
}
#[derive(Default)]
struct Progress {
    history_start: usize,
    stall: StallGuard,
    observed_reads: Option<PresentedReads>,
    completion_retries: completion::CloseoutRetries,
    first_edit_reads: u8,
    restored_source: SourceCoverage,
}
#[derive(Default)]
struct Inputs {
    scoped_retry_input: Option<MeteredWire>,
    opening_input: Option<MeteredWire>,
    nearby_window_input: Option<MeteredWire>,
    last_soft_compaction: Cell<Option<usize>>,
    previous_prefix: Vec<String>,
}
#[derive(Default)]
struct Retries {
    feedback: String,
    retry_count: u64,
    output_retry_count: u64,
    output_budget: u64,
    legacy_byte_cap: Option<usize>,
}
struct Turn {
    workspace: Snapshot,
    context_retry: Option<ContextRetry>,
    missing: Vec<String>,
    solution_pending: bool,
    remaining_tokens: u64,
    remaining_tools: u64,
    changed_paths: Vec<String>,
}

pub(super) async fn drive(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: &Run,
    model: &mut impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
) -> Result<(RunOutcome, String), String> {
    if let Some((_, outcome, message)) = stopped(work) {
        return Ok((outcome, message.into()));
    }
    if ledger.task.acceptance_criteria.is_empty() {
        return Ok((
            RunOutcome::NeedsInput,
            "Define at least one acceptance check.".into(),
        ));
    }
    if let Some(outcome) = recover_tool_work(ledger, store, run, tools, control, work).await? {
        return Ok(outcome);
    }

    let refresh_recovered_solution =
        refresh_solution(ledger, run, model.preserves_request_prefix());
    let project_instructions = match tools.project_instructions(work) {
        Ok(instructions) => instructions,
        Err(error) => return Ok((RunOutcome::Blocked, error)),
    };
    let adaptive = run.profile == ProfileId::Adaptive;
    let verified_resume = ledger.resumed_verified_closeout
        && (!run.profile.uses_solution()
            || !solution::delivery_pending(ledger, &run.baseline, run.profile));
    let try_resumed_closeout = !verified_resume && run.format_on_closeout.is_some();
    let scope = ReplayScope {
        binding: &run.model,
        version: model.replay_version(),
        profile: run.profile,
        client: model.client_id(),
    };
    let recovery = Recovery::new(ledger, run, model.preserves_request_prefix());

    let model_tools = offered_tools(ledger, run, model.preserves_request_prefix());
    let progress = Progress {
        history_start: ledger.history.len(),
        observed_reads: adaptive.then(|| adaptive::archived_reads(ledger)),
        ..Default::default()
    };
    let mut driver = Driver {
        ledger,
        store,
        run,
        model,
        tools,
        control,
        work,
        scope,
        project_instructions,
        model_tools,
        refresh_recovered_solution,
        verified_resume,
        try_resumed_closeout,
        recovery,
        review: None,
        progress,
        inputs: Inputs::default(),
        retries: Retries {
            output_budget: run.budget.initial_output(),
            ..Default::default()
        },
    };
    loop {
        if let Some(outcome) = driver.advance().await? {
            return Ok(outcome);
        }
    }
}
fn refresh_solution(ledger: &Ledger, run: &Run, preserve: bool) -> bool {
    let revision_start = ledger.history.len() - ledger.revision_history().len();
    let recovery_start = ledger
        .recovery_start
        .unwrap_or(ledger.history.len())
        .max(revision_start);
    run.profile.uses_solution()
        && !preserve
        && ledger.history[recovery_start..].iter().any(|entry| {
            entry
                .confirmed_file_edits()
                .iter()
                .any(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
        })
}
fn offered_tools(ledger: &Ledger, run: &Run, preserve: bool) -> Vec<ToolSpec> {
    let adaptive = run.profile == ProfileId::Adaptive;
    let model_has_commands = (!ledger.task.allowed_commands.is_empty()
        || !run.granted_commands.is_empty())
        && !closeout_format::formatter_only_for_model(ledger, run);
    let mut model_tools = run.profile.runtime_tools(model_has_commands, preserve);
    if adaptive || !ledger.documents().is_empty() {
        model_tools.extend(crate::tool_specs::MEMORY_TOOLS.iter().cloned());
    }

    model_tools
}
fn next_local_check(
    ledger: &Ledger,
    run: &Run,
    solution_snapshot: Option<&Snapshot>,
    can_request: bool,
) -> Option<ToolCall> {
    let adaptive = run.profile == ProfileId::Adaptive;
    let planned_tool = match solution_snapshot {
        Some(workspace) => solution::next_tool(ledger, run, workspace),
        None => change_plan::next_check(ledger, run),
    };

    if let Some(action) = planned_tool.or_else(|| {
        adaptive
            .then(|| early_checks::next_after_adaptive_edit(ledger, run))
            .flatten()
    }) {
        return Some(action);
    }
    if !can_request {
        return None;
    }
    early_checks::next_check(ledger, run.budget.tools, |id| {
        solution_snapshot
            .is_none_or(|workspace| !solution::defers_triggered_check(ledger, workspace, id))
    })
    .or_else(|| {
        (!adaptive)
            .then(|| {
                behavior::next_check(ledger, run)
                    .or_else(|| early_checks::after_first_source_edit(ledger, run))
            })
            .flatten()
    })
}
impl<S: EventStore, M: ModelAdapter, T: ToolExecutor, E: FnMut(&Envelope), F: FnMut(&str)>
    Driver<'_, '_, S, M, T, E, F>
{
    async fn local(&mut self, actions: impl IntoIterator<Item = ToolCall>) -> Step {
        let ledger = &mut *self.ledger;
        let store = &mut *self.store;
        let tools = &mut *self.tools;
        let run = self.run;
        let control = &mut *self.control;
        let work = self.work;

        for call in actions {
            queue_runtime_tool(ledger, store, call, &mut control.on_event)?;
            if let Some(stop) =
                execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
            {
                return Ok(Some(stop));
            }
        }
        Ok(None)
    }

    async fn advance(&mut self) -> Step {
        let ledger = &mut *self.ledger;
        let run = self.run;
        let work = self.work;

        if let Some((_, outcome, message)) = stopped(work) {
            return Ok(Some((outcome, message.into())));
        }
        let context_retry = match ContextRetry::pending(
            ledger.context_limit_recovery.as_ref(),
            run.budget.input_bytes,
        ) {
            Ok(retry) => retry,
            Err(reason) => return Ok(Some((RunOutcome::Blocked, reason))),
        };
        let remaining_tokens = run.budget.remaining(ledger);
        let solution_snapshot = if run.profile.uses_solution() {
            match self.tools.snapshot(work).await {
                Ok(snapshot) => Some(snapshot),
                Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
            }
        } else {
            None
        };
        let model_stop = model_budget_stop(&run.budget, ledger.run_attempts, remaining_tokens);

        if !self.verified_resume
            && let Some(check) = next_local_check(
                ledger,
                run,
                solution_snapshot.as_ref(),
                model_stop.is_none(),
            )
        {
            return self.local([check]).await;
        }
        if std::mem::take(&mut self.try_resumed_closeout)
            && let Some(outcome) =
                closeout_format::resume(ledger, self.store, self.tools, run, self.control, work)
                    .await?
        {
            return Ok(Some(outcome));
        }
        if let Some(reason) = model_stop {
            return self.model_limit(reason).await;
        }
        let workspace = match solution_snapshot {
            Some(s) => s,
            None => match self.tools.snapshot(work).await {
                Ok(s) => s,
                Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
            },
        };
        if let Some(message) = self.stale_workspace(&workspace) {
            return Ok(Some((RunOutcome::Blocked, message.into())));
        }
        let turn = Turn::new(self.ledger, run, workspace, remaining_tokens, context_retry);
        self.prepare(turn).await
    }

    fn stale_workspace(&self, workspace: &Snapshot) -> Option<&'static str> {
        if self.verified_resume && workspace != &self.run.baseline {
            return Some("The verified workspace changed before closeout could resume.");
        }
        if self.ledger.review_finding.as_ref().is_some_and(|finding| {
            finding.externally_reported && !finding.edited && workspace != &finding.snapshot
        }) {
            return Some("The workspace changed before the scoped regression repair.");
        }
        None
    }
    async fn model_limit(&mut self, reason: String) -> Step {
        if self.verified_resume {
            return Ok(Some((RunOutcome::BudgetExhausted, reason)));
        }
        settle_model_limit(
            self.ledger,
            self.store,
            self.tools,
            self.run,
            self.control,
            self.work,
            reason,
        )
        .await
        .map(Some)
    }
}
impl Turn {
    fn new(
        ledger: &Ledger,
        run: &Run,
        workspace: Snapshot,
        remaining_tokens: u64,
        context_retry: Option<ContextRetry>,
    ) -> Self {
        let missing = completion::missing(&ledger.task, &ledger.history, &workspace);
        let solution_pending = run.profile.uses_solution()
            && solution::delivery_pending(ledger, &workspace, run.profile);
        let remaining_tools = run.budget.tools.saturating_sub(ledger.run_tools);
        let changed_paths = request::changed_paths(ledger);

        Self {
            workspace,
            missing,
            solution_pending,
            remaining_tools,
            remaining_tokens,
            changed_paths,
            context_retry,
        }
    }
}

use crate::run::diagnostic_repair::RepairView;
struct AfterBatch {
    dispatch_focused_checks: bool,
    repair_recheck: Option<ToolCall>,
    focused: bool,
    repairing_review: bool,
    replay_native: bool,
}
impl AfterBatch {
    fn new(
        request: &PreparedRequest,
        repair_view: &mut Option<RepairView<'_>>,
        reviewing: bool,
        repairing_review: bool,
    ) -> Self {
        let repair_only = request.repair_only;
        let repair_inspection = request.repair_inspection;
        if repair_only
            && !repair_inspection
            && let Some(view) = repair_view
        {
            view.remove_sibling_inspection();
        }
        let dispatch_focused_checks = repair_only
            && repair_view
                .as_ref()
                .is_some_and(|view| view.needs_full_verification());
        let repair_recheck = repair_view
            .as_ref()
            .filter(|_| repair_only && !dispatch_focused_checks)
            .and_then(|view| view.recheck_criterion())
            .map(|id| ToolCall::Verify {
                criterion_id: id.to_owned(),
            });

        let focused =
            dispatch_focused_checks || request.compact_delivery || repair_recheck.is_some();
        Self {
            dispatch_focused_checks,
            repair_recheck,
            focused,
            repairing_review,
            replay_native: !focused && !reviewing,
        }
    }
}
struct Validation<'a> {
    ledger: &'a Ledger,
    run: &'a Run,
    scope: ReplayScope<'a>,
    context: &'a Context<'a>,
    review_turn: Option<&'a ContractReview>,
    review_repair: Option<&'a ReviewRepair<'a>>,
    repair: Option<&'a RepairView<'a>>,
    restored_source: &'a SourceCoverage,
}
struct Exchange {
    start: Envelope,
    result: Reply,
    decoded_reply: bool,
    samples: Samples,
}
struct Samples {
    scoped_wire: Option<Vec<u8>>,
    opening_wire: Option<Vec<u8>>,
    window_wire: Option<Vec<u8>>,
}
use exchange::send;
