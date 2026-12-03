use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
};

use super::{Cause, DiagnosticRepair, Run, compiler_location, current_failure};

pub(super) const ZERO_TESTS_DIAGNOSTIC: &str =
    "The registered Cargo regression executed zero tests.";

pub(super) fn detect(ledger: &Ledger, run: &Run, workspace: &Snapshot) -> Option<DiagnosticRepair> {
    let mut candidates = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter_map(|criterion| {
            let target = Path::new(criterion.after_write.as_deref()?);
            let (proof_index, failure) = current_failure(ledger, run, workspace, &criterion.id)?;
            let revision_start = ledger.history.len() - ledger.revision_history().len();
            let writes = ledger.history.get(revision_start..proof_index)?;
            if !super::super::early_checks::wrote_path(writes, target) {
                return None;
            }
            let evidence = failure.result.verification_evidence.as_deref()?;
            let (hunk_line, diagnostic) = if evidence.no_tests_executed {
                (1, ZERO_TESTS_DIAGNOSTIC.into())
            } else {
                diagnostic(&failure.result.output, target)?
            };
            Some(DiagnosticRepair {
                path: target.to_str()?.into(),
                hunk_line,
                diagnostic,
                proof_index,
                cause: Cause::RegressionBuild {
                    criterion: criterion.id.clone(),
                },
            })
        });
    let repair = candidates.next()?;
    candidates.next().is_none().then_some(repair)
}

fn diagnostic(output: &str, target: &Path) -> Option<(usize, String)> {
    let rows: Vec<_> = output.lines().collect();
    let mut errors = rows.windows(2).filter_map(|pair| {
        let description = pair[0];
        if !(description.starts_with("error: ") || description.starts_with("error[E")) {
            return None;
        }
        let (path, line) = compiler_location(pair[1])?;
        Some((path, line, description))
    });
    let (path, line, description) = errors.next()?;
    if path != target || errors.any(|(path, _, _)| path != target) {
        return None;
    }
    Some((line, format!("{description}\n{}:{line}", path.display())))
}

pub(super) fn sibling_read(
    history: &[ToolExchange],
    target: &Path,
    end_line: usize,
) -> Option<ToolCall> {
    let parent = target.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    if has_sibling_read(history, parent, target, end_line) {
        return None;
    }
    let path = current_history(history).find_map(|entry| {
        if !matches!(&entry.intent.call, ToolCall::ListFiles { path: Some(path) } if Path::new(path) == parent)
            || entry.result.status != ToolStatus::Ok
        {
            return None;
        }
        let listing = entry.result.output.strip_prefix("Git workspace paths (untrusted names):\n")?;
        let listing: serde_json::Value = serde_json::from_str(listing).ok()?;
        listing["paths"].as_array()?.iter().filter_map(serde_json::Value::as_str)
            .filter(|path| eligible_sibling(Path::new(path), parent, target))
            .min().map(str::to_owned)
    })?;
    Some(ToolCall::ReadFile {
        path,
        start_line: Some(1),
        end_line: Some(end_line),
    })
}

pub(super) fn example_action(history: &[ToolExchange], target: &Path) -> Option<ToolCall> {
    const EXAMPLE_LINES: usize = 120;
    let parent = target.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    let path = parent.to_str()?.to_owned();
    let listing = ToolCall::ListFiles { path: Some(path) };
    if let Some(read) = sibling_read(history, target, EXAMPLE_LINES) {
        let ToolCall::ReadFile { path, .. } = &read else {
            return None;
        };
        let already_attempted = current_history(history)
            .take_while(|entry| {
                !entry
                    .confirmed_file_edits()
                    .iter()
                    .any(|edit| edit.path == *path)
            })
            .any(|entry| entry.result.status != ToolStatus::Skipped && entry.intent.call == read);
        return (!already_attempted).then_some(read);
    }
    let attempted = current_history(history)
        .any(|entry| entry.result.status != ToolStatus::Skipped && entry.intent.call == listing);
    let observed_sibling = has_sibling_read(history, parent, target, 1);
    (!attempted && !observed_sibling).then_some(listing)
}

fn current_history(history: &[ToolExchange]) -> impl Iterator<Item = &ToolExchange> {
    history
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions())
}

fn has_sibling_read(
    history: &[ToolExchange],
    parent: &Path,
    target: &Path,
    end_line: usize,
) -> bool {
    let mut modified = BTreeSet::new();
    current_history(history).any(|entry| {
        modified.extend(
            entry
                .confirmed_file_edits()
                .iter()
                .map(|edit| edit.path.as_str()),
        );
        matches!(entry.intent.call, ToolCall::ReadFile { start_line, end_line: end, .. }
            if start_line.is_none_or(|start| start == 1) && end.is_none_or(|end| end >= end_line))
            && entry.file_version().is_some_and(|(path, _)| {
                !modified.contains(path) && eligible_sibling(Path::new(path), parent, target)
            })
    })
}

fn eligible_sibling(path: &Path, parent: &Path, target: &Path) -> bool {
    path != target
        && path.parent() == Some(parent)
        && path.extension().is_some_and(|extension| extension == "rs")
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Effect, FileChange, FileReadDigest, ToolIntent, ToolResult};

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
    fn example_lookup_lists_once_and_rereads_only_after_a_version_change() {
        let target = Path::new("tests/new.rs");
        let listing = ToolCall::ListFiles {
            path: Some("tests".into()),
        };
        assert_eq!(example_action(&[], target), Some(listing.clone()));
        let listing = exchange(
            listing,
            Effect::ReadOnly,
            ToolResult::new(
                ToolStatus::Ok,
                "Git workspace paths (untrusted names):\n{\"paths\":[\"tests/new.rs\",\"tests/example.rs\",\"../../old.rs\"]}",
            ),
        );
        let read = ToolCall::ReadFile {
            path: "tests/example.rs".into(),
            start_line: Some(1),
            end_line: Some(120),
        };
        let mut history = vec![listing];
        assert_eq!(example_action(&history, target), Some(read.clone()));
        history.push(exchange(
            read.clone(),
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Error, "read error"),
        ));
        assert_eq!(example_action(&history, target), None);
        let mut observed = ToolResult::new(ToolStatus::Ok, "example");
        observed.file_read_sha256 = Some(Box::new(FileReadDigest("old".into())));
        history.push(exchange(read.clone(), Effect::ReadOnly, observed));
        assert_eq!(example_action(&history, target), None);
        history.push(exchange(
            ToolCall::WriteFile {
                path: "tests/example.rs".into(),
                contents: "modified".into(),
                expected_sha256: Some("old".into()),
            },
            Effect::Files(vec![FileChange {
                path: "tests/example.rs".into(),
                before: Some("old".into()),
                after: "new".into(),
                preserve_displaced: false,
            }]),
            ToolResult::new(ToolStatus::Ok, "written"),
        ));
        assert_eq!(example_action(&history, target), Some(read));
    }

    #[test]
    fn plain_rust_fixture_diagnostic_requires_the_registered_file() {
        let error =
            "error: expected one of `!` or `::`, found `<eof>`\n --> tests/events.rs:1:1\n   |\n";
        assert_eq!(
            diagnostic(error, Path::new("tests/events.rs")).unwrap().0,
            1
        );
        assert!(diagnostic(error, Path::new("src/lib.rs")).is_none());
        let conflicting = format!("{error}error[E0308]: type mismatch\n --> src/main.rs:2:1");
        assert!(diagnostic(&conflicting, Path::new("tests/events.rs")).is_none());
    }
}
