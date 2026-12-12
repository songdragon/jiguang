//! Project settled step evidence from the journal for the next model request.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::{completion, task::Task};

use super::*;

struct CompletedStep<'a> {
    step: &'a Step,
    progress: &'a [ToolExchange],
}

fn completed_steps<'a>(state: &'a State<'a>, ledger: &'a Ledger) -> Vec<CompletedStep<'a>> {
    let outcomes: BTreeSet<_> = state.completed_outcomes().collect();
    let active_binding = state.step().map(|step| state.accepted.binding(step));
    let history = ledger.revision_history();
    let mut active_solution = None;
    let mut completed = Vec::new();
    for (index, entry) in history.iter().enumerate() {
        if let Some(solution) = submission(entry) {
            active_solution = Some(solution);
        }
        let Some((solution, receipt)) = active_solution.as_ref() else {
            continue;
        };
        let Some(binding) = selection(entry) else {
            continue;
        };
        if Some(binding) == active_binding.as_ref()
            || binding.solution_id != receipt.solution_id
            || binding.version != receipt.version
            || binding.task_revision != ledger.task.revision
        {
            continue;
        }
        let Some(step) = solution.steps.iter().find(|step| {
            step.id == binding.step_id
                && step.covers.iter().all(|outcome| outcomes.contains(outcome))
        }) else {
            continue;
        };
        if let Some(step) = completed_step(step, entry, &history[index + 1..], &ledger.task) {
            completed.push(step);
        }
    }
    completed
}

fn submission(entry: &ToolExchange) -> Option<(&crate::solution::Solution, state::Acceptance)> {
    let ToolCall::SubmitSolution { solution } = &entry.intent.call else {
        return None;
    };
    if entry.result.status != ToolStatus::Ok {
        return None;
    }
    Some((solution, serde_json::from_str(&entry.result.output).ok()?))
}

fn completed_step<'a>(
    step: &'a Step,
    entry: &'a ToolExchange,
    later: &'a [ToolExchange],
    task: &Task,
) -> Option<CompletedStep<'a>> {
    let ToolCall::PlanChange { plan, .. } = &entry.intent.call else {
        return None;
    };
    let end = later
        .iter()
        .position(|entry| selection(entry).is_some() || submission(entry).is_some())
        .unwrap_or(later.len());
    let progress = &later[..end];
    let selected = Selected {
        plan,
        snapshot: serde_json::from_str(&entry.result.output).ok()?,
        progress,
    };
    progress
        .iter()
        .rev()
        .filter_map(|receipt| receipt.result.verification_evidence.as_deref())
        .any(|proof| selected.complete(task, step, &proof.before))
        .then_some(CompletedStep { step, progress })
}

fn selection(entry: &ToolExchange) -> Option<&crate::solution::StepBinding> {
    match &entry.intent.call {
        ToolCall::PlanChange {
            solution_step: Some(binding),
            ..
        } if entry.result.status == ToolStatus::Ok => Some(binding),
        _ => None,
    }
}

fn latest_edits(progress: &[ToolExchange]) -> BTreeMap<&str, (&FileChange, &ToolExchange)> {
    let mut files = BTreeMap::new();
    for entry in progress {
        for edit in entry.confirmed_file_edits() {
            if edit.before.as_deref() != Some(edit.after.as_str()) {
                files.insert(edit.path.as_str(), (edit, entry));
            }
        }
    }
    files
}

/// Read at most two affected files for the preceding step, through the original
/// executor. A durable attempt prevents retries at a denied path or empty file.
pub(super) fn next_read(state: &State<'_>, ledger: &Ledger) -> Option<ToolCall> {
    let completed = completed_steps(state, ledger);
    let previous = completed.last()?;
    let active = state.step()?;
    let files = latest_edits(previous.progress);
    files
        .values()
        .filter(|(edit, _)| !active.paths.contains(&edit.path))
        .take(2)
        .find_map(|(edit, write)| {
            let call = read_changed_interface(edit, write, ledger.current_revision_source());
            let attempted = ledger
                .revision_history()
                .iter()
                .skip_while(|entry| !std::ptr::eq(*entry, *write))
                .any(|entry| entry.intent.call == call && entry.intent.replay.is_none());
            let already_read = current_read(ledger, &edit.path, &edit.after, Some(&call)).is_some();
            (!attempted && !already_read).then_some(call)
        })
}

fn read_changed_interface(
    edit: &FileChange,
    write: &ToolExchange,
    history: &[ToolExchange],
) -> ToolCall {
    let path = &edit.path;
    let anchor =
        match &write.intent.call {
            ToolCall::ApplyPatch { edits } => edits
                .iter()
                .find(|patch| &patch.path == path)
                .and_then(|patch| {
                    patch
                        .old
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                }),
            _ => None,
        };
    let changed_line = anchor.and_then(|anchor| {
        let version = edit.before.as_deref()?;
        history.iter().rev().find_map(|entry| {
            if entry.file_version()? != (path.as_str(), version)
                || !matches!(entry.intent.call, ToolCall::ReadFile { .. })
            {
                return None;
            }
            change_plan::numbered_lines(entry)
                .find_map(|(line, text)| (text.trim() == anchor).then_some(line))
        })
    });
    let start = changed_line.unwrap_or(1).saturating_sub(8).max(1);
    ToolCall::ReadFile {
        path: path.clone(),
        start_line: Some(start),
        end_line: Some(start + 71),
    }
}

fn current_read<'a>(
    ledger: &'a Ledger,
    path: &str,
    digest: &str,
    cover: Option<&ToolCall>,
) -> Option<&'a ToolExchange> {
    let history = ledger.current_revision_source();
    if change_plan::recent_file_version(history, path)? != digest {
        return None;
    }
    history.iter().rev().find(|entry| {
        matches!(entry.intent.call, ToolCall::ReadFile { .. })
            && entry.file_version() == Some((path, digest))
            && cover.is_none_or(|call| covers_start(entry, call))
    })
}

fn covers_start(entry: &ToolExchange, call: &ToolCall) -> bool {
    let ToolCall::ReadFile {
        start_line: Some(start),
        ..
    } = call
    else {
        return false;
    };
    entry.result.file_read_page.as_ref().is_some_and(|page| {
        page.first_line <= *start && page.last_complete_line.is_some_and(|end| end >= *start)
    })
}

fn read_evidence(entry: &ToolExchange, path: &str, digest: &str) -> Value {
    let page = entry.result.file_read_page.as_deref();
    let mut rows: Vec<_> = change_plan::numbered_lines(entry)
        .filter(|(number, _)| {
            page.is_none_or(|page| page.last_complete_line.is_some_and(|end| *number <= end))
        })
        .collect();
    // Prefer external declarations and nearby continuation lines in dense files.
    if rows.len() > 20 {
        let mut keep = std::collections::BTreeSet::from_iter(0..6);
        for (index, (_, line)) in rows.iter().enumerate() {
            if line.trim_start().starts_with("pub ") || line.trim_start().starts_with("pub(") {
                keep.extend(index..(index + 3).min(rows.len()));
            }
        }
        rows = keep.into_iter().take(24).map(|index| rows[index]).collect();
    }
    let source: String = rows
        .into_iter()
        .filter(|(_, text)| text.len() <= 256)
        .map(|(line, text)| format!("{line} | {text}\n"))
        .collect();
    json!({
        "path": path, "sha256": digest, "read_execution_id": entry.intent.execution_id,
        "page": page, "source_excerpt": source
    })
}

fn checks(completed: &CompletedStep<'_>, task: &Task, workspace: &Snapshot) -> Vec<Value> {
    let check = ToolCall::Verify {
        criterion_id: completed.step.criterion_id.clone(),
    };
    std::iter::once(check)
        .chain(completed.step.behavior_call())
        .filter_map(|call| {
            let (entry, proof) = completed.progress.iter().rev().find_map(|entry| {
                let proof = entry.result.verification_evidence.as_deref()?;
                (entry.intent.call == call
                    && completion::assess_solution_receipt(task, entry, &proof.before).is_ok())
                .then_some((entry, proof))
            })?;
            Some(json!({
                "call": call, "receipt": entry.intent.execution_id,
                "checked_snapshot": proof.before.fingerprint, "exit_code": proof.exit_code,
                "current_snapshot": &proof.before == workspace, "artifacts": entry.result.artifacts,
            }))
        })
        .collect()
}

fn upstream_sources(
    completed: &CompletedStep<'_>,
    ledger: &Ledger,
    current: &impl Fn(&str, &str) -> bool,
) -> Vec<Value> {
    latest_edits(completed.progress).into_iter().take(4).map(|(path, (edit, write))| {
        let focused = read_changed_interface(edit, write, ledger.current_revision_source());
        let source = current(path, &edit.after).then(|| {
            current_read(ledger, path, &edit.after, Some(&focused))
                .or_else(|| current_read(ledger, path, &edit.after, None))
                .map(|read| read_evidence(read, path, &edit.after))
        }).flatten();
        json!({"path": path, "write_receipt": write.intent.execution_id, "current_source": source})
    }).collect()
}

pub(super) fn projection(
    state: &State<'_>,
    ledger: &Ledger,
    workspace: &Snapshot,
    current: impl Fn(&str, &str) -> bool,
) -> Value {
    let prior = completed_steps(state, ledger);
    let dependencies: Vec<_> = prior
        .iter()
        .rev()
        .take(3)
        .map(|completed| {
            json!({
                "step": completed.step.id,
                "behavior": completed.step.behavior,
                "covers": completed.step.covers,
                "checks": checks(completed, &ledger.task, workspace),
                "source": upstream_sources(completed, ledger, &current),
            })
        })
        .collect();
    let entrypoint = state.step().and_then(|step| {
        let path = step.entrypoint.as_str();
        let digest = change_plan::recent_file_version(ledger.current_revision_source(), path)?;
        if !current(path, digest) {
            return None;
        }
        current_read(ledger, path, digest, None).map(|entry| read_evidence(entry, path, digest))
    });
    json!({
        "task_revision": ledger.task.revision,
        "workspace": workspace.fingerprint,
        "fulfilled_outcomes": state.completed_outcomes().collect::<Vec<_>>(),
        "current_obligation": state.step().map(|step| json!({
            "id": step.id, "behavior": step.behavior, "covers": step.covers,
            "entrypoint": step.entrypoint, "entrypoint_source": entrypoint,
            "write_paths": step.paths, "registered_check": step.criterion_id,
            "behavior_check": step.behavior_check,
        })),
        "dependencies": dependencies,
    })
}
