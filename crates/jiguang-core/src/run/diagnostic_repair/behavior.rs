use std::{collections::BTreeSet, path::Path};

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
    task::Task,
};

use super::{
    Cause, DiagnosticRepair, Run,
    assertion::{current_source_observations, latest_file_edit, numbered_row, observed_source},
    current_failure,
};

pub(super) fn after_edit(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Option<DiagnosticRepair> {
    let (proof_index, failed) = current_failure(ledger, run, workspace, "behavior")?;
    if ledger.history[proof_index + 1..]
        .iter()
        .any(ToolExchange::may_change_workspace)
    {
        return None;
    }
    let history = ledger.history.get(..proof_index)?;
    let last_edit = history
        .iter()
        .rposition(ToolExchange::may_change_workspace)?;
    history[last_edit].confirmed_single_file_edit()?;
    if !compiled_after_edit(ledger, run, workspace, last_edit) {
        return None;
    }
    let output = &failed.result.output;
    let mut offset = output.len().saturating_sub(1536);
    while !output.is_char_boundary(offset) {
        offset += 1;
    }
    let tail = &output[offset..];
    let terminal_error = tail
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(tail);
    let origin = observed_error_origin(&ledger.task, history, terminal_error).ok()?;
    let edit = origin.unwrap_or(last_edit);
    let diagnostic = if origin.is_some() {
        compact_failure(tail, terminal_error)
    } else {
        tail.to_owned()
    };
    let change = history[edit].confirmed_single_file_edit()?;
    if !ledger.task.names_path(Path::new(&change.path)) {
        return None;
    }
    let (line, changed_lines) = edit_line(history, edit, &change.path)?;
    Some(DiagnosticRepair {
        path: change.path.clone(),
        hunk_line: line,
        diagnostic,
        proof_index,
        cause: Cause::BehaviorAfterEdit {
            changed_lines,
            observed_origin: origin.is_some(),
        },
    })
}

fn compact_failure(tail: &str, terminal_error: &str) -> String {
    let mut frames = tail
        .lines()
        .zip(tail.lines().skip(1))
        .filter_map(|(frame, code)| {
            let frame = frame.trim_start().strip_prefix("File \"")?;
            let (_, function) = frame.rsplit_once(", in ")?;
            let code = code.strip_prefix("    ")?.trim();
            (!code.is_empty()).then_some(format!("{function}: {code}"))
        })
        .collect::<Vec<_>>();
    frames.push(terminal_error.to_owned());
    frames.join("\n")
}

fn compiled_after_edit(ledger: &Ledger, run: &Run, workspace: &Snapshot, last_edit: usize) -> bool {
    let Some(compile) = ledger.task.criterion("compile") else {
        return false;
    };
    ledger.history[last_edit + 1..].iter().rev().find(|entry| {
        matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
            && entry.result.status != ToolStatus::Skipped
    }).and_then(|entry| entry.result.verification_evidence.as_deref()).is_some_and(|proof| {
        proof.criterion_id == compile.id && proof.argv == compile.argv
            && proof.task_revision == run.task_revision && proof.exit_code == Some(0)
            && proof.before == *workspace && proof.after.as_ref() == Some(workspace)
    })
}

fn observed_error_origin(
    task: &Task,
    history: &[ToolExchange],
    diagnostic: &str,
) -> Result<Option<usize>, ()> {
    let mut origins = task.named_files().into_iter().filter_map(|path| {
        let (index, entry) = latest_file_edit(history, &path)?;
        let change = entry.confirmed_single_file_edit()?;
        current_source_observations(&history[index + 1..], &path, &change.after)
            .any(|(_, source)| {
                source.lines().filter_map(numbered_row).any(|(_, code)| {
                    error_prefix(code).is_some_and(|prefix| diagnostic.contains(prefix))
                })
            })
            .then_some(index)
    });
    let first = origins.next();
    if origins.next().is_some() {
        return Err(());
    }
    Ok(first)
}

fn error_prefix(code: &str) -> Option<&str> {
    let code = code.trim();
    if code.starts_with("//") {
        return None;
    }
    let (_, format) = code.split_once("format!(\"")?;
    let (prefix, _) = format.split_once('{')?;
    let label = prefix.strip_suffix(": ")?;
    (label.len() >= 4
        && label.len() <= 64
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-' | b'_')))
    .then_some(prefix)
}

fn edit_line(history: &[ToolExchange], index: usize, path: &str) -> Option<(usize, usize)> {
    let ToolCall::EditFile {
        version_id, edits, ..
    } = &history[index].intent.call
    else {
        return None;
    };
    let receipt = history.get(..index)?.get(version_id.checked_sub(1)?)?;
    let (observed_path, digest) = receipt.file_version()?;
    if observed_path != path {
        return None;
    }
    // Keep the implementation that changed the most visible text ahead of a
    // smaller wiring edit in the same confirmed file version.
    let edit = edits
        .iter()
        .rev()
        .max_by_key(|edit| edit.new.lines().count())?;
    let first = edit.old.lines().next()?;
    let matches = |source: &str| {
        source
            .lines()
            .filter_map(numbered_row)
            .filter_map(|(line, text)| (text == first).then_some(line))
            .collect::<BTreeSet<_>>()
    };
    let lines = matches(observed_source(receipt, path, digest)?);
    let lines = if lines.is_empty() {
        history[..index]
            .iter()
            .filter_map(|entry| observed_source(entry, path, digest))
            .flat_map(matches)
            .collect()
    } else {
        lines
    };
    if lines.len() != 1 {
        return None;
    }
    Some((*lines.first()?, edit.new.lines().count().clamp(1, 80)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Effect, FileChange, FileReadDigest, ToolIntent, ToolResult};

    fn observed_edit(path: &str) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: "edit".into(),
                batch_id: None,
                call: ToolCall::EditFile {
                    path: path.into(),
                    version_id: 1,
                    edits: vec![],
                },
                effect: Effect::Files(vec![FileChange {
                    path: path.into(),
                    before: Some("before".into()),
                    after: "after".into(),
                    preserve_displaced: true,
                }]),
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, ""),
        }
    }

    fn read(path: &str, digest: &str, source: &str) -> ToolExchange {
        let mut result = ToolResult::new(ToolStatus::Ok, format!("{path}\n8 | {source}\n"));
        result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
        ToolExchange {
            intent: ToolIntent {
                execution_id: "read".into(),
                batch_id: None,
                call: ToolCall::ReadFile {
                    path: path.into(),
                    start_line: None,
                    end_line: None,
                },
                effect: Effect::ReadOnly,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn localizes_a_nested_runtime_error_only_with_current_unambiguous_source() {
        let task = Task {
            id: "case".into(),
            revision: 1,
            goal: "Update `src/service.rs` and `src/dispatch.rs`.".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let service = "src/service.rs";
        let dispatch = "src/dispatch.rs";
        let source = r#"format!("Account storage: {error}")"#;
        let error = "AssertionError: command failed: app: Account storage: conversion error";
        let mut history = vec![
            observed_edit(service),
            read(service, "after", source),
            observed_edit(dispatch),
            read(dispatch, "after", r#"format!("User action: {error}")"#),
        ];
        assert_eq!(observed_error_origin(&task, &history, error), Ok(Some(0)));
        assert_eq!(
            observed_error_origin(&task, &history, "Unattributed"),
            Ok(None)
        );

        history.push(read(dispatch, "after", source));
        assert_eq!(observed_error_origin(&task, &history, error), Err(()));
        history.push(read(service, "different", "// no longer current"));
        assert_eq!(observed_error_origin(&task, &history, error), Ok(Some(2)));
        history.push(read(dispatch, "other", "// no longer current"));
        assert_eq!(observed_error_origin(&task, &history, error), Ok(None));
    }

    #[test]
    fn compact_diagnostic_preserves_the_observed_failing_invocation() {
        let error = "AssertionError: app: Account storage: conversion error";
        let trace = format!(
            "  File \"/tmp/check.py\", line 8, in test_defaults\n    rows = run_query()\n  File \"/tmp/check.py\", line 4, in run_query\n    assert response.success\n{error}\n"
        );
        assert_eq!(
            compact_failure(&trace, error),
            format!(
                "test_defaults: rows = run_query()\nrun_query: assert response.success\n{error}"
            )
        );
        assert_eq!(compact_failure(error, error), error);
    }
}
