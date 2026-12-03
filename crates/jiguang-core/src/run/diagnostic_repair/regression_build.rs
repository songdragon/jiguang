use std::path::{Component, Path};

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
};

use super::{Cause, DiagnosticRepair, Run, compiler_location, current_failure};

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
            let (hunk_line, diagnostic) = diagnostic(&failure.result.output, target)?;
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
    let mut newer = history
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions());
    if newer.clone().any(|entry| {
        matches!(entry.intent.call, ToolCall::ReadFile { start_line, end_line: end, .. }
            if start_line.is_none_or(|start| start == 1) && end.is_none_or(|end| end >= end_line))
            && entry
                .file_version()
                .is_some_and(|(path, _)| eligible_sibling(Path::new(path), parent, target))
    }) {
        return None;
    }
    let path = newer.find_map(|entry| {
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
