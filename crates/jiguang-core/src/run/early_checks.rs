use std::path::Path;

use crate::{
    event::Ledger,
    ports::{Effect, Snapshot, ToolCall, ToolExchange, ToolStatus},
    profile::ProfileId,
    task::{AcceptanceCriterion, Task},
};

use super::{
    Run,
    delivery::{DeliveryBudget, is_discovery},
    diagnostic_repair::current_failure,
};

pub(super) fn continue_baseline_discovery(ledger: &Ledger, run: &Run) -> bool {
    let Some(entry) = ledger.history.last() else {
        return false;
    };
    let ToolCall::Verify { criterion_id } = &entry.intent.call else {
        return false;
    };
    let Some(check) = ledger.task.criterion(criterion_id) else {
        return false;
    };
    check.after_write.is_none()
        && entry
            .failed_verification(check, run.task_revision)
            .is_some_and(|proof| proof.before == run.baseline)
        && ledger.pending_batch.as_ref().is_some_and(|batch| {
            batch.calls[batch.next..]
                .iter()
                .all(|planned| is_discovery(&planned.call))
        })
}

pub(super) fn prewrite_search_read(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if !matches!(
        run.profile,
        ProfileId::OpenAiResponsesV9 | ProfileId::DeepSeekFlashMessagesV19
    ) || run.resumed_from.is_some()
        || ledger.recovery_start.is_some()
        || workspace != &run.baseline
        || !delivery.is_some_and(DeliveryBudget::can_inspect_before_edit)
    {
        return None;
    }
    let (failure_index, _) = current_failure(ledger, run, workspace, "behavior")?;
    let discovery = &ledger.history[failure_index + 1..];
    if discovery.iter().any(|entry| {
        entry.may_change_workspace()
            || matches!(&entry.intent.call, ToolCall::ReadFile { path, .. }
                if ledger.task.names_path(Path::new(path)))
    }) {
        return None;
    }
    discovery
        .iter()
        .find_map(|entry| search_read(entry, &ledger.task))
}

fn search_read(entry: &ToolExchange, task: &Task) -> Option<ToolCall> {
    let ToolCall::Search {
        query,
        path: Some(path),
    } = &entry.intent.call
    else {
        return None;
    };
    if entry.result.status != ToolStatus::Ok
        || entry.intent.effect != Effect::ReadOnly
        || !task.names_path(Path::new(path))
    {
        return None;
    }
    let line = unique_search_line(&entry.result.output, path, query)?;
    let (before, after) = if query.starts_with("fn ") {
        (4, 72)
    } else {
        (28, 48)
    };
    Some(ToolCall::ReadFile {
        path: path.clone(),
        start_line: Some(line.saturating_sub(before).max(1)),
        end_line: Some(line.saturating_add(after)),
    })
}

fn unique_search_line(output: &str, path: &str, query: &str) -> Option<usize> {
    let (heading, hit) = output.trim_end_matches('\n').split_once('\n')?;
    if !heading.starts_with("Matches: 1.") || !heading.ends_with(" Limited: false.") {
        return None;
    }
    let (line, source) = hit.strip_prefix(path)?.strip_prefix(':')?.split_once(':')?;
    let line = line.parse::<usize>().ok()?;
    (line > 0 && !source.contains('\n') && !query.is_empty() && source.contains(query))
        .then_some(line)
}

pub(super) fn near_delivery_budget(run: &Run, remaining_tokens: u64) -> bool {
    let output = run.budget.output_tokens;
    matches!(
        run.profile,
        ProfileId::OpenAiResponsesV3
            | ProfileId::OpenAiResponsesV4
            | ProfileId::OpenAiResponsesV5
            | ProfileId::OpenAiResponsesV6
            | ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
            | ProfileId::OpenAiResponsesV9
    ) && remaining_tokens <= output.saturating_mul(2).saturating_add(output / 2)
}

pub(super) fn delivery_recheck(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if workspace == &run.baseline
        || ledger.recovery_start.is_some()
        || missing.len() != ledger.task.acceptance_criteria.len()
        || !delivery.is_some_and(DeliveryBudget::can_recheck_before_write)
    {
        return None;
    }
    let history = ledger.run_history();
    let mut checks = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.after_write.is_none() && can_recheck(check, history, run));
    let single = checks.next()?;
    checks.next().is_none().then(|| ToolCall::Verify {
        criterion_id: single.id.clone(),
    })
}

fn can_recheck(check: &AcceptanceCriterion, history: &[ToolExchange], run: &Run) -> bool {
    let Some((index, entry)) = history.iter().enumerate().rfind(|(_, entry)| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
    }) else {
        return false;
    };
    let Some(proof) = entry.failed_verification(check, run.task_revision) else {
        return false;
    };
    proof.before == run.baseline
        && history[index + 1..]
            .iter()
            .flat_map(ToolExchange::confirmed_file_edits)
            .any(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
}

pub(super) fn next_check(ledger: &Ledger, tool_limit: u64) -> Option<ToolCall> {
    // Leave a slot for the model to act on the diagnostic.
    if tool_limit.saturating_sub(ledger.run_tools) <= 1 {
        return None;
    }
    let history = ledger.revision_history();
    ledger.task.acceptance_criteria.iter().find_map(|check| {
        let path = Path::new(check.after_write.as_deref()?);
        (wrote_path(history, path)
            && !history.iter().any(|entry| {
                entry.result.status != ToolStatus::Skipped
                    && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
            }))
        .then(|| ToolCall::Verify {
            criterion_id: check.id.clone(),
        })
    })
}

pub(super) fn after_first_source_edit(ledger: &Ledger, run: &Run) -> Option<ToolCall> {
    if !matches!(
        run.profile,
        ProfileId::DeepSeekFlashMessagesV18 | ProfileId::DeepSeekFlashMessagesV19
    ) || ledger.recovery_start.is_some()
        || run.budget.tools.saturating_sub(ledger.run_tools)
            <= ledger.task.acceptance_criteria.len() as u64 + 1
    {
        return None;
    }
    let compile = ledger
        .task
        .criterion("compile")
        .filter(|check| check.after_write.is_none())?;
    let history = ledger.revision_history();
    let first_edit = history.iter().position(|entry| {
        entry.confirmed_file_edits().iter().any(|change| {
            change.path.ends_with(".rs")
                && change.before.as_deref() != Some(change.after.as_str())
                && !ledger
                    .task
                    .acceptance_criteria
                    .iter()
                    .any(|check| check.after_write.as_deref() == Some(change.path.as_str()))
        })
    })?;
    let checked = history[first_edit + 1..].iter().any(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
    });
    (!checked).then(|| ToolCall::Verify {
        criterion_id: compile.id.clone(),
    })
}

pub(super) fn wrote_path(history: &[ToolExchange], path: &Path) -> bool {
    history
        .iter()
        .flat_map(ToolExchange::confirmed_file_edits)
        .any(|change| {
            Path::new(&change.path) == path
                && change.before.as_deref() != Some(change.after.as_str())
        })
}

pub(super) fn behavior_after_compile(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "behavior")
        || missing.iter().any(|id| id == "compile")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64
    {
        return None;
    }
    let behavior = ledger.task.criterion("behavior")?;
    ledger.task.criterion("compile")?;
    if behavior.after_write.is_some() {
        return None;
    }
    let history = ledger.revision_history();
    let last_edit = history
        .iter()
        .rposition(|entry| entry.confirmed_single_file_edit().is_some())?;
    let checked = history[last_edit + 1..].iter().any(|entry| {
        entry
            .result
            .verification_evidence
            .as_deref()
            .is_some_and(|proof| {
                proof.criterion_id == behavior.id
                    && proof.task_revision == run.task_revision
                    && proof.before == *workspace
                    && proof.after.as_ref() == Some(workspace)
            })
    });
    (!checked).then(|| ToolCall::Verify {
        criterion_id: behavior.id.clone(),
    })
}

pub(super) fn compile_after_failed_behavior(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "compile")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64
    {
        return None;
    }
    let compile = ledger
        .task
        .criterion("compile")
        .filter(|check| check.after_write.is_none())?;
    let (index, _) = current_failure(ledger, run, workspace, "behavior")?;
    let history = ledger.history.get(..index)?;
    let last_effect = history
        .iter()
        .rposition(ToolExchange::may_change_workspace)?;
    let change = history[last_effect].confirmed_single_file_edit()?;
    if !ledger.task.names_path(Path::new(&change.path)) {
        return None;
    }
    let attempted = ledger.history[last_effect + 1..].iter().any(|entry| {
        matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
            && entry.result.status != ToolStatus::Skipped
    });
    (!attempted).then(|| ToolCall::Verify {
        criterion_id: compile.id.clone(),
    })
}

pub(super) fn quality_after_test_failure(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "quality")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64 + 2
    {
        return None;
    }
    let quality = ledger
        .task
        .criterion("quality")
        .filter(|check| check.after_write.is_none())?;
    let has_executed_failure = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.after_write.is_some())
        .filter_map(|check| current_failure(ledger, run, workspace, &check.id))
        .any(|(_, entry)| entry.result.output.contains("test result: FAILED."));
    if !has_executed_failure {
        return None;
    }
    let already_checked = ledger.revision_history().iter().rev()
        .take_while(|entry| !entry.may_change_workspace())
        .any(|entry| {
            matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == quality.id)
                && entry.result.status != ToolStatus::Skipped
        });
    (!already_checked).then(|| ToolCall::Verify {
        criterion_id: quality.id.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        event::{Envelope, Event},
        model::ModelBinding,
        ports::{ToolIntent, ToolResult, VerificationEvidence},
    };

    const HEADER: &str =
        "Matches: 1. Unreadable, non-text or oversized files skipped: 0. Limited: false.\n";

    fn exchange(call: ToolCall, effect: Effect, result: ToolResult) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: "fixture".into(),
                batch_id: None,
                call,
                effect,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn search_read_requires_a_single_exact_path_and_literal_match() {
        let parse =
            |hit| unique_search_line(&format!("{HEADER}{hit}"), "src/search.rs", "fn search");
        assert_eq!(parse("src/search.rs:399:    fn search("), Some(399));
        assert_eq!(parse("src/search.rs:0:fn search("), None);
        assert_eq!(parse("src/search.rs:399:fn similar("), None);
        assert_eq!(parse("src/search.rs.alt:399:fn search("), None);
        assert_eq!(
            parse("src/search.rs:399:fn search(\nsrc/search.rs:456:fn search("),
            None
        );
        assert_eq!(
            unique_search_line(
                "Matches: 2. Limited: false.\nsrc/search.rs:399:fn search(",
                "src/search.rs",
                "fn search"
            ),
            None
        );
    }

    #[test]
    fn opens_a_bounded_named_source_read_once_after_confirmed_baseline_failure() {
        let behavior = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Fail on the original source".into(),
            argv: vec!["fixture".into()],
            after_write: None,
        };
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Correct `src/{search,read}.rs` and add regression coverage".into(),
            constraints: vec![],
            acceptance_criteria: vec![
                behavior.clone(),
                AcceptanceCriterion {
                    id: "regression".into(),
                    after_write: Some("tests/regression.rs".into()),
                    ..behavior.clone()
                },
            ],
            allowed_commands: vec![],
        };
        let mut ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            seq: 1,
            at_ms: 0,
            task_id: task.id.clone(),
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
            },
        }])
        .unwrap();
        let baseline = Snapshot {
            fingerprint: "baseline".into(),
            head: None,
        };
        let mut run = Run {
            id: "run".into(),
            resumed_from: None,
            task_revision: 1,
            baseline: baseline.clone(),
            baseline_diff: None,
            model: ModelBinding::Fake {
                script: "fixture".into(),
            },
            profile: ProfileId::DeepSeekFlashMessagesV19,
            client: None,
            budget: Default::default(),
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            acknowledge_uncertain: false,
        };
        let mut failure = ToolResult::new(ToolStatus::Error, "recorded failure");
        failure.verification_evidence = Some(Box::new(VerificationEvidence {
            task_revision: 1,
            criterion_id: behavior.id.clone(),
            argv: behavior.argv,
            exit_code: Some(1),
            before: baseline.clone(),
            after: Some(baseline.clone()),
            legacy: false,
        }));
        ledger.history = vec![exchange(
            ToolCall::Verify {
                criterion_id: behavior.id,
            },
            Effect::Command,
            failure,
        )];
        let search = |path: &str| {
            exchange(
                ToolCall::Search {
                    query: "fn search".into(),
                    path: Some(path.to_owned()),
                },
                Effect::ReadOnly,
                ToolResult::new(ToolStatus::Ok, format!("{HEADER}{path}:399:    fn search(")),
            )
        };
        ledger.history.push(search("src/unrelated.rs"));
        let missing = ["behavior".into(), "regression".into()];
        let planned_read = |ledger: &Ledger, run: &Run, snapshot: &Snapshot, slots| {
            let budget = DeliveryBudget::plan(ledger, &missing, slots);
            prewrite_search_read(ledger, run, snapshot, budget.as_ref())
        };
        assert_eq!(planned_read(&ledger, &run, &baseline, 12), None);
        ledger.history.push(search("src/search.rs"));
        let expected = ToolCall::ReadFile {
            path: "src/search.rs".into(),
            start_line: Some(395),
            end_line: Some(471),
        };
        for profile in [
            ProfileId::DeepSeekFlashMessagesV19,
            ProfileId::OpenAiResponsesV9,
        ] {
            run.profile = profile;
            assert_eq!(
                planned_read(&ledger, &run, &baseline, 12),
                Some(expected.clone())
            );
        }
        assert_eq!(planned_read(&ledger, &run, &baseline, 3), None);
        let changed = Snapshot {
            fingerprint: "changed".into(),
            head: None,
        };
        assert_eq!(planned_read(&ledger, &run, &changed, 12), None);
        ledger.history.push(exchange(
            expected,
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Error, "read failed"),
        ));
        assert_eq!(planned_read(&ledger, &run, &baseline, 12), None);
    }
}
