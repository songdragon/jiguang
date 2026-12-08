use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange},
};

use super::{
    Cause, DiagnosticRepair, Run, assertion::numbered_row, compiler_location, current_failure,
};

pub(super) struct Caller {
    pub(super) path: String,
    pub(super) line: usize,
    pub(super) invocation: String,
}

pub(super) fn detect(ledger: &Ledger, run: &Run, workspace: &Snapshot) -> Option<DiagnosticRepair> {
    let (proof_index, failure) = current_clippy_failure(ledger, run, workspace)?;
    let mut rows = failure.result.output.lines();
    let diagnostic =
        rows.find(|line| line.starts_with("error: this function has too many arguments ("))?;
    let (definition, line) = compiler_location(rows.next()?)?;
    if !ledger.task.names_path(definition)
        || !super::super::early_checks::wrote_path(ledger.revision_history(), definition)
    {
        return None;
    }
    let signature = rows
        .take(8)
        .filter_map(numbered_row)
        .find_map(|(number, text)| (number == line).then_some(text))?;
    let (_, function) = signature.split_once("fn ")?;
    let (function, _) = function.split_once('(')?;
    let module = definition.file_stem()?.to_str()?;
    if !identifier(module) || !identifier(function) {
        return None;
    }
    let invocation = format!("{module}::{function}(");
    let (path, caller_line) = caller_site(ledger, definition, &invocation)?;
    Some(DiagnosticRepair {
        path: definition.to_str()?.to_owned(),
        hunk_line: line,
        diagnostic: diagnostic.to_owned(),
        proof_index,
        cause: Cause::SignatureLint(Caller {
            path,
            line: caller_line,
            invocation,
        }),
    })
}

pub(super) fn minimum_rust_version(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Option<DiagnosticRepair> {
    if run.profile != crate::profile::ProfileId::OpenAiResponsesV9 {
        return None;
    }
    let (proof_index, failure) = current_clippy_failure(ledger, run, workspace)?;
    let (path, hunk_line, diagnostic) = minimum_rust_sites(&failure.result.output)?;
    if !ledger.task.names_path(path)
        || !super::super::early_checks::wrote_path(ledger.revision_history(), path)
    {
        return None;
    }
    Some(DiagnosticRepair {
        path: path.to_str()?.to_owned(),
        hunk_line,
        diagnostic,
        proof_index,
        cause: Cause::MinimumRustVersion,
    })
}

fn current_clippy_failure<'a>(
    ledger: &'a Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Option<(usize, &'a ToolExchange)> {
    ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.is_cargo_clippy())
        .filter_map(|check| current_failure(ledger, run, workspace, &check.id))
        .max_by_key(|(index, _)| *index)
        .or_else(|| {
            // Older tasks may register a wrapper under the conventional quality ID.
            current_failure(ledger, run, workspace, "quality")
        })
}

fn minimum_rust_sites(output: &str) -> Option<(&Path, usize, String)> {
    let mut sites = Vec::new();
    let mut rows = output.lines();
    while let Some(description) = rows.next() {
        if !description.starts_with("error:")
            || description.starts_with("error: could not compile ")
        {
            continue;
        }
        if !description.starts_with("error: current MSRV (Minimum Supported Rust Version) is ")
            || !description.contains("this item is stable since")
        {
            return None;
        }
        let (path, line) = compiler_location(rows.next()?)?;
        sites.push((path, line, description));
    }
    sites.sort_unstable_by_key(|(_, line, _)| *line);
    let (path, first_line, _) = *sites.first()?;
    if sites
        .iter()
        .any(|(file, line, _)| *file != path || line - first_line > 35)
    {
        return None;
    }
    let diagnostic = sites
        .into_iter()
        .map(|(path, line, description)| format!("{}:{line}: {description}", path.display()))
        .collect::<Vec<_>>()
        .join("\n");
    Some((path, first_line, diagnostic))
}

fn caller_site(ledger: &Ledger, definition: &Path, invocation: &str) -> Option<(String, usize)> {
    let mut sites = BTreeSet::new();
    let mut latest_versions = BTreeMap::new();
    for read in ledger.revision_history().iter().rev() {
        let Some((path, version)) = read.file_version() else {
            continue;
        };
        let file = Path::new(path);
        if file == definition
            || !ledger.task.names_path(file)
            || !matches!(read.intent.call, ToolCall::ReadFile { .. })
        {
            continue;
        }
        if *latest_versions.entry(path).or_insert(version) != version {
            continue;
        }
        sites.extend(
            read.result
                .output
                .lines()
                .filter_map(numbered_row)
                .filter_map(|(line, text)| text.contains(invocation).then_some((path, line))),
        );
    }
    let mut sites = sites.into_iter();
    let (path, line) = sites.next()?;
    sites.next().is_none().then(|| (path.to_owned(), line))
}

pub(super) fn observes_unique_invocation(source: &str, invocation: &str) -> bool {
    // The former call line locates the read window. An intervening edit can shift the call.
    let mut calls = source
        .lines()
        .filter_map(numbered_row)
        .filter(|(_, text)| !text.trim_start().starts_with("//") && text.contains(invocation));
    calls.next().is_some() && calls.next().is_none()
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_caller_excerpt_can_relocate_one_invocation() {
        let source = "207 |         } => {\n209 |             inspection::status(\n";
        assert!(observes_unique_invocation(source, "inspection::status("));
        assert!(!observes_unique_invocation(source, "inspection::tasks("));
        let duplicated = format!("{source}210 |             inspection::status(\n");
        assert!(!observes_unique_invocation(
            &duplicated,
            "inspection::status("
        ));
    }

    #[test]
    fn groups_nearby_msrv_diagnostics_and_rejects_mixed_or_unbounded_errors() {
        let lint = "error: current MSRV (Minimum Supported Rust Version) is `1.89.0` but this item is stable since `1.91.0`";
        let output = format!(
            "{lint}\n --> src/preview.rs:677:22\n{lint}\n --> src/preview.rs:669:15\n{lint}\n --> src/preview.rs:676:20\nerror: could not compile `fixture` due to 3 previous errors"
        );
        let (path, line, diagnostic) = minimum_rust_sites(&output).unwrap();
        assert_eq!((path, line), (Path::new("src/preview.rs"), 669));
        assert!(diagnostic.contains("src/preview.rs:677:"));
        assert!(minimum_rust_sites(&output.replace("677:22", "721:22")).is_none());
        assert!(
            minimum_rust_sites(&output.replace("src/preview.rs:676", "src/other.rs:676")).is_none()
        );
        assert!(minimum_rust_sites(&format!("{output}\nerror: unexpected type")).is_none());
    }
}
