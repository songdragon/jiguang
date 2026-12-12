use crate::{
    completion::{self, MissingReason},
    context::Context,
    event::Ledger,
    ports::{Snapshot, ToolCall},
    profile::ProfileId,
};

use super::{
    DiagnosticRepair, RepairView, Run, Stage, assertion, behavior, compiler_site, current_failure,
    missing_function, regression_build, signature_lint,
};
use crate::run::delivery::DeliveryBudget;

const MAX_FOCUSED_EDITS: usize = 2;

pub(in crate::run) enum RecoveryEntry {
    WithSource,
    Read(Vec<ToolCall>),
}

enum CompilerRecovery {
    Read(ToolCall),
    Repair(DiagnosticRepair),
}

struct Focus {
    repair: DiagnosticRepair,
    anchor: Snapshot,
    edit_attempted: bool,
}

pub(in crate::run) struct Recovery {
    history_start: usize,
    enabled: bool,
    signature_lint: bool,
    focus: Option<Focus>,
    attempted_sites: Vec<(String, usize, String)>,
}

impl Recovery {
    pub(in crate::run) fn new(ledger: &Ledger, run: &Run, preserves_prefix: bool) -> Self {
        let enabled = !preserves_prefix && DiagnosticRepair::supports(run);
        let focus = enabled
            .then(|| DiagnosticRepair::detect(ledger, run))
            .flatten()
            .map(|repair| Focus {
                repair,
                anchor: run.baseline.clone(),
                edit_attempted: false,
            });
        Self {
            history_start: ledger.history.len(),
            enabled,
            signature_lint: !preserves_prefix && run.profile.stages_cli_dependency(),
            focus,
            attempted_sites: Vec::new(),
        }
    }

    pub(in crate::run) fn view<'a>(&'a self, context: &Context<'a>) -> Option<RepairView<'a>> {
        let focus = self.focus.as_ref()?;
        focus
            .repair
            .view(context, &focus.anchor, focus.edit_attempted)
    }

    pub(in crate::run) fn enter(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<RecoveryEntry> {
        if !self.can_enter(ledger) {
            return None;
        }
        let repair = self
            .current_registered_assertion(ledger, run, workspace)
            .or_else(|| self.current_assertion(ledger, run, workspace))?;
        if prefers_resume_verification(ledger, run, &repair) {
            return None;
        }
        self.activate(ledger, run, workspace, repair)
    }

    pub(in crate::run) fn prepare_formatter_read(
        &self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<ToolCall> {
        let focus = self.focus.as_ref()?;
        if !matches!(
            run.profile,
            ProfileId::DeepSeekFlashMessagesV19 | ProfileId::OpenAiResponsesV9
        ) || !self.can_enter(ledger)
            || !matches!(focus.repair.cause, super::Cause::Formatter)
            || run.budget.tools.saturating_sub(ledger.run_tools)
                <= ledger.task.acceptance_criteria.len() as u64 + 1
        {
            return None;
        }
        let history = ledger.history.get(focus.repair.proof_index + 1..)?;
        let observation = focus.repair.read_diagnostic_source();
        (matches!(
            focus.repair.stage(history, &focus.anchor, workspace),
            Some(Stage::Read)
        ) && !history.iter().any(|entry| entry.intent.call == observation))
        .then_some(observation)
    }

    pub(in crate::run) fn prepare_check_repair(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<RecoveryEntry> {
        if !self.can_enter(ledger) {
            return None;
        }
        let remaining_tools = run.budget.tools.saturating_sub(ledger.run_tools);
        if remaining_tools <= ledger.task.acceptance_criteria.len() as u64 + 2 {
            // Keep enough tools to read, edit and recheck an independently identified failure.
            if run.profile != ProfileId::DeepSeekFlashMessagesV19 || remaining_tools < 3 {
                return None;
            }
            let repair = behavior::after_edit(ledger, run, workspace).filter(|repair| {
                matches!(
                    repair.cause,
                    super::Cause::BehaviorAfterEdit {
                        observed_origin: true,
                        ..
                    }
                )
            })?;
            return self.activate(ledger, run, workspace, repair);
        }
        let repair = match run.profile {
            ProfileId::DeepSeekFlashMessagesV19 => {
                match Self::flash_compiler(ledger, run, workspace) {
                    Some(CompilerRecovery::Read(read)) => {
                        return Some(RecoveryEntry::Read(vec![read]));
                    }
                    Some(CompilerRecovery::Repair(repair)) => repair,
                    None => behavior::after_edit(ledger, run, workspace)?,
                }
            }
            ProfileId::OpenAiResponsesV4
            | ProfileId::OpenAiResponsesV5
            | ProfileId::OpenAiResponsesV6
            | ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
            | ProfileId::OpenAiResponsesV9 => {
                signature_lint::minimum_rust_version(ledger, run, workspace)
                    .or_else(|| self.current_missing_function(ledger, run, workspace))?
            }
            _ => return None,
        };
        self.activate(ledger, run, workspace, repair)
    }

    pub(in crate::run) fn prepare_signature_lint(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<RecoveryEntry> {
        if !self.signature_lint
            || !self.has_repair_capacity(ledger)
            || run.budget.tools.saturating_sub(ledger.run_tools)
                < ledger.task.acceptance_criteria.len() as u64 + 4
        {
            return None;
        }
        let repair = signature_lint::detect(ledger, run, workspace)?;
        self.activate(ledger, run, workspace, repair)
    }

    fn flash_compiler(
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<CompilerRecovery> {
        let (index, failure) = ledger
            .task
            .acceptance_criteria
            .iter()
            .filter(|check| check.is_compile_check())
            .filter_map(|check| current_failure(ledger, run, workspace, &check.id))
            .max_by_key(|(index, _)| *index)?;
        let start = ledger.history.len() - ledger.revision_history().len();
        let before_check = ledger.history.get(start..index)?;
        let parse = |log: &str| compiler_site::from_failure(&ledger.task, index, log, before_check);
        let inline = parse(&failure.result.output);
        let Some(artifact) = compiler_site::omitted_stderr(failure) else {
            return inline.map(CompilerRecovery::Repair);
        };
        // Keep the single-page recovery policy for short logs. For a long
        // capture, a usable inline diagnostic can already drive the repair.
        if artifact.bytes > 12 * 1024 && inline.is_some() {
            return inline.map(CompilerRecovery::Repair);
        }
        match compiler_site::recover_stderr(artifact, &ledger.history[index + 1..]) {
            compiler_site::StderrRecovery::Complete(log) => {
                parse(&log).map(CompilerRecovery::Repair)
            }
            compiler_site::StderrRecovery::Read(read)
                if Self::can_read_compiler_stderr(ledger, run) =>
            {
                Some(CompilerRecovery::Read(read))
            }
            _ => inline.map(CompilerRecovery::Repair),
        }
    }

    fn can_read_compiler_stderr(ledger: &Ledger, run: &Run) -> bool {
        run.budget.tools.saturating_sub(ledger.run_tools)
            > ledger.task.acceptance_criteria.len() as u64 + 3
            && ledger
                .revision_history()
                .iter()
                .any(|entry| !entry.confirmed_file_edits().is_empty())
    }

    fn current_missing_function(
        &self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<DiagnosticRepair> {
        let (proof_index, failure) = ledger
            .task
            .acceptance_criteria
            .iter()
            .filter_map(|check| current_failure(ledger, run, workspace, &check.id))
            .max_by_key(|(index, _)| *index)?;
        let first_write = if matches!(
            run.profile,
            ProfileId::OpenAiResponsesV5
                | ProfileId::OpenAiResponsesV6
                | ProfileId::OpenAiResponsesV7
                | ProfileId::OpenAiResponsesV8
                | ProfileId::OpenAiResponsesV9
        ) && run.resumed_from.is_some()
            && workspace == &run.baseline
        {
            // The verifier still has to match the current revision and the exact resumed snapshot.
            ledger.history.len() - ledger.revision_history().len()
        } else {
            self.history_start
        };
        let writes = ledger.history.get(first_write..proof_index)?;
        missing_function::from_failure(proof_index, failure, writes)
    }

    pub(in crate::run) fn prepare_registered_regression(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<RecoveryEntry> {
        let eligible = match run.profile {
            ProfileId::OpenAiResponsesV6 => {
                run.resumed_from.is_some() && workspace == &run.baseline
            }
            ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
            | ProfileId::OpenAiResponsesV9
            | ProfileId::DeepSeekFlashMessagesV19 => true,
            _ => false,
        };
        if !eligible
            || !self.enabled
            || !self.has_phase_capacity(ledger, true)
            || run.budget.tools.saturating_sub(ledger.run_tools)
                <= ledger.task.acceptance_criteria.len() as u64 + 1
        {
            return None;
        }
        let flash = run.profile == ProfileId::DeepSeekFlashMessagesV19;
        let can_read_example = flash
            && run.budget.tools.saturating_sub(ledger.run_tools)
                > ledger.task.acceptance_criteria.len() as u64 + 3;
        if flash && let Some(repair) = regression_build::detect(ledger, run, workspace) {
            let example =
                (can_read_example && repair.needs_fixture_example() && !repair.local_delimiter())
                    .then(|| {
                        regression_build::sibling_read(
                            &ledger.history,
                            std::path::Path::new(&repair.path),
                            85,
                        )
                    })
                    .flatten();
            let entry = self.activate(ledger, run, workspace, repair)?;
            return Some(append_example(entry, example));
        }
        let repair = self.current_registered_assertion(ledger, run, workspace)?;
        if prefers_resume_verification(ledger, run, &repair) {
            return None;
        }
        if flash && (repair.fake_script_format_failed() || repair.nested_fixture_check_failed()) {
            return self.prepare_fake_script(ledger, run, workspace, repair, can_read_example);
        }
        let distant_fixture = flash && repair.hunk_line > 96;
        let read_lifecycle = distant_fixture
            || repair.rejected_cli_subcommand().is_some()
            || repair.fixture_setup_needs_prefix()
            || repair.fixture_setup_failed();
        let example = can_read_example
            .then(|| {
                regression_build::sibling_read(
                    &ledger.history,
                    std::path::Path::new(&repair.path),
                    if repair.fixture_setup_failed() {
                        230
                    } else if read_lifecycle {
                        200
                    } else {
                        125
                    },
                )
            })
            .flatten();
        let fixture = (distant_fixture
            && run.budget.tools.saturating_sub(ledger.run_tools)
                > ledger.task.acceptance_criteria.len() as u64 + 4
            && repair
                .fixture_source(&ledger.history[repair.proof_index + 1..])
                .is_none())
        .then(|| ToolCall::ReadFile {
            path: repair.path.clone(),
            start_line: Some(1),
            end_line: Some(96),
        });
        let diagnostic_read = repair.read_diagnostic_source();
        let setup_prefix = (flash && repair.fixture_setup_needs_prefix())
            || (run.profile == ProfileId::OpenAiResponsesV9
                && (repair.rejected_cli_argument().is_some()
                    || repair.required_cli_argument().is_some()));
        let prefix = (setup_prefix
            || (repair.hunk_line <= 96
                && !repair
                    .recent_source(&ledger.history[repair.proof_index + 1..])
                    .is_some_and(|(_, source)| source.starts_with("1 | "))))
        .then(|| ToolCall::ReadFile {
            path: repair.path.clone(),
            start_line: Some(1),
            end_line: Some(if setup_prefix {
                160
            } else {
                repair.hunk_line.saturating_add(42)
            }),
        });
        let entry = self.activate(ledger, run, workspace, repair)?;
        let entry = match (entry, prefix) {
            (RecoveryEntry::Read(mut calls), Some(prefix))
                if calls.first() == Some(&diagnostic_read) =>
            {
                calls[0] = prefix;
                RecoveryEntry::Read(calls)
            }
            (RecoveryEntry::WithSource, Some(prefix)) => RecoveryEntry::Read(vec![prefix]),
            (entry, _) => entry,
        };
        Some(append_example(append_example(entry, fixture), example))
    }

    fn prepare_fake_script(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
        repair: DiagnosticRepair,
        can_read_example: bool,
    ) -> Option<RecoveryEntry> {
        let source = ToolCall::ReadFile {
            path: repair.path.clone(),
            start_line: Some(1),
            end_line: Some(240),
        };
        let already_read = ledger.history[repair.proof_index + 1..]
            .iter()
            .any(|entry| {
                entry.intent.call == source
                    && entry.result.status != crate::ports::ToolStatus::Skipped
            });
        let diagnostic = repair.read_diagnostic_source();
        let contract = can_read_example
            .then(|| {
                regression_build::contract_read(
                    &ledger.task,
                    std::path::Path::new(&repair.path),
                    ledger.revision_history(),
                )
            })
            .flatten();
        let entry = self.activate(ledger, run, workspace, repair)?;
        let entry = match entry {
            RecoveryEntry::WithSource if can_read_example && !already_read => {
                RecoveryEntry::Read(vec![source])
            }
            RecoveryEntry::Read(mut calls)
                if can_read_example && !already_read && calls.first() == Some(&diagnostic) =>
            {
                calls[0] = source;
                RecoveryEntry::Read(calls)
            }
            entry => entry,
        };
        Some(append_example(entry, contract))
    }

    pub(in crate::run) fn prepare_regression_example(
        &self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
        missing: &[String],
        delivery: Option<&DeliveryBudget<'_>>,
    ) -> Option<ToolCall> {
        let baseline_creation = run.profile == ProfileId::BaselineV1;
        let focused_profile = matches!(
            run.profile,
            ProfileId::OpenAiResponsesV9 | ProfileId::DeepSeekFlashMessagesV19
        ) && self.can_enter(ledger);
        if !(baseline_creation || focused_profile)
            || ledger.recovery_start.is_some()
            || !delivery.is_some_and(|budget| budget.can_use_discovery_slots_before_edit(2))
        {
            return None;
        }
        let target = if let Some(focus) = &self.focus {
            let repair = &focus.repair;
            let history = ledger.history.get(repair.proof_index + 1..)?;
            if !repair.needs_fixture_example()
                || !matches!(
                    repair.stage(history, &focus.anchor, workspace),
                    Some(Stage::Edit)
                )
            {
                return None;
            }
            std::path::Path::new(&repair.path)
        } else {
            let passing = |id: &str| {
                ledger.task.criterion(id).is_some() && !missing.iter().any(|value| value == id)
            };
            if !run.profile.regression_creation_ready(passing) {
                return None;
            }
            delivery
                .filter(|plan| plan.pending_file_missing())?
                .pending_path()?
        };
        regression_build::example_action(ledger.current_revision_source(), target)
    }

    fn can_enter(&self, ledger: &Ledger) -> bool {
        self.enabled && self.has_repair_capacity(ledger)
    }

    fn has_repair_capacity(&self, ledger: &Ledger) -> bool {
        self.has_phase_capacity(ledger, false)
    }

    fn has_phase_capacity(&self, ledger: &Ledger, registered_test: bool) -> bool {
        ledger.recovery_start.is_none()
            && self
                .attempted_sites
                .iter()
                .filter(|(path, _, _)| {
                    ledger
                        .task
                        .acceptance_criteria
                        .iter()
                        .any(|check| check.after_write.as_deref() == Some(path.as_str()))
                        == registered_test
                })
                .take(MAX_FOCUSED_EDITS)
                .count()
                < MAX_FOCUSED_EDITS
    }

    fn activate(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
        repair: DiagnosticRepair,
    ) -> Option<RecoveryEntry> {
        let registered_test = ledger
            .task
            .acceptance_criteria
            .iter()
            .any(|check| check.after_write.as_deref() == Some(repair.path.as_str()));
        if !self.has_phase_capacity(ledger, registered_test) {
            return None;
        }
        let allow_changed_diagnostic = run.profile == ProfileId::OpenAiResponsesV9
            || matches!(repair.cause, super::Cause::BehaviorAfterEdit { .. })
            || repair.diagnostic == regression_build::ZERO_TESTS_DIAGNOSTIC;
        let reached_fixture_verification = run.profile == ProfileId::DeepSeekFlashMessagesV19
            && repair.nested_fixture_check_failed();
        if self.attempted_sites.iter().any(|(path, line, diagnostic)| {
            let advanced = reached_fixture_verification
                && diagnostic.contains(assertion::FAKE_SCRIPT_FORMAT_ERROR);
            *path == repair.path
                && *line == repair.hunk_line
                && !advanced
                && (!allow_changed_diagnostic || *diagnostic == repair.diagnostic)
        }) || self.focus.as_ref().is_some_and(|focus| {
            focus.repair.proof_index > repair.proof_index
                || (focus.repair.proof_index == repair.proof_index
                    && (!repair.registered_assertion_scope()
                        || focus.repair.registered_assertion_scope()))
        }) {
            return None;
        }
        let history = &ledger.history[repair.proof_index + 1..];
        let reads_left = run
            .budget
            .tools
            .saturating_sub(ledger.run_tools + ledger.task.acceptance_criteria.len() as u64 + 1);
        let mut reads = match repair.stage(history, workspace, workspace)? {
            Stage::Edit => Vec::new(),
            Stage::Read if reads_left > 0 => vec![repair.read_diagnostic_source()],
            Stage::Read => return None,
            Stage::Verify => return None,
        };
        if reads_left > reads.len() as u64 {
            reads.extend(repair.read_supplemental_site(history));
        }
        let entry = if reads.is_empty() {
            RecoveryEntry::WithSource
        } else {
            RecoveryEntry::Read(reads)
        };
        self.focus = Some(Focus {
            repair,
            anchor: workspace.clone(),
            edit_attempted: false,
        });
        Some(entry)
    }

    fn current_assertion(
        &self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<DiagnosticRepair> {
        let gaps = completion::gaps(&ledger.task, &ledger.history, workspace);
        let [gap] = gaps.as_slice() else { return None };
        if gap.reason != MissingReason::Failed {
            return None;
        }
        let (index, failure) = current_failure(ledger, run, workspace, &gap.criterion_id)?;
        // Only the latest mutation before this proof can authorize a localized edit.
        let edit = ledger
            .history
            .get(self.history_start..index)?
            .iter()
            .rfind(|entry| entry.may_change_workspace())?;
        DiagnosticRepair::assertion(index, failure, std::slice::from_ref(edit))
    }

    fn current_registered_assertion(
        &self,
        ledger: &Ledger,
        run: &Run,
        workspace: &Snapshot,
    ) -> Option<DiagnosticRepair> {
        let since_revision = ledger.history.len() - ledger.revision_history().len();
        let mut repairs = ledger.task.acceptance_criteria.iter().filter_map(|check| {
            let path = check.after_write.as_deref()?;
            let (index, failure) = current_failure(ledger, run, workspace, &check.id)?;
            let history = ledger.history.get(since_revision..index)?;
            DiagnosticRepair::registered_assertion(
                index,
                failure,
                history,
                path,
                matches!(
                    run.profile,
                    ProfileId::OpenAiResponsesV9 | ProfileId::DeepSeekFlashMessagesV19
                ),
            )
        });
        let repair = repairs.next()?;
        repairs.next().is_none().then_some(repair)
    }

    pub(in crate::run) fn record_edit_attempt(&mut self) {
        if let Some(focus) = &mut self.focus {
            focus.edit_attempted = true;
            let site = (
                focus.repair.path.clone(),
                focus.repair.hunk_line,
                focus.repair.diagnostic.clone(),
            );
            if !self.attempted_sites.contains(&site) {
                self.attempted_sites.push(site);
            }
        }
        self.focus.take_if(|focus| focus.repair.rechecks_failure());
    }
}

fn prefers_resume_verification(ledger: &Ledger, run: &Run, repair: &DiagnosticRepair) -> bool {
    run.profile == ProfileId::DeepSeekFlashMessagesV19
        && repair.registered_assertion_scope()
        && super::assertion::verified_resume_caller(
            &ledger.history[repair.proof_index].result.output,
            &repair.path,
        )
        .is_some()
}

fn append_example(entry: RecoveryEntry, example: Option<ToolCall>) -> RecoveryEntry {
    match (entry, example) {
        (RecoveryEntry::Read(mut calls), Some(example)) => {
            calls.push(example);
            RecoveryEntry::Read(calls)
        }
        (RecoveryEntry::WithSource, Some(example)) => RecoveryEntry::Read(vec![example]),
        (entry, _) => entry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        event::{Envelope, Event},
        task::{AcceptanceCriterion, Task},
    };

    #[test]
    fn source_repairs_do_not_consume_the_registered_regression_capacity() {
        let target = "tests/regression.rs";
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Deliver the change and its regression.".into(),
            constraints: vec![],
            allowed_commands: vec![],
            acceptance_criteria: vec![AcceptanceCriterion {
                id: "test".into(),
                requirement: "Run the regression.".into(),
                argv: vec!["test".into()],
                kind: None,
                after_write: Some(target.into()),
            }],
        };
        let ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            seq: 1,
            at_ms: 0,
            task_id: task.id.clone(),
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
                documents: vec![],
            },
        }])
        .unwrap();
        let mut recovery = Recovery {
            history_start: 0,
            enabled: true,
            signature_lint: true,
            focus: None,
            attempted_sites: vec![
                ("src/cli.rs".into(), 3, "compiler error".into()),
                ("src/store.rs".into(), 8, "behavior failure".into()),
            ],
        };
        assert!(!recovery.has_repair_capacity(&ledger));
        assert!(recovery.has_phase_capacity(&ledger, true));
        recovery
            .attempted_sites
            .push((target.into(), 1, "parse error".into()));
        assert!(recovery.has_phase_capacity(&ledger, true));
        recovery
            .attempted_sites
            .push((target.into(), 9, "assertion error".into()));
        assert!(!recovery.has_phase_capacity(&ledger, true));
    }
}
