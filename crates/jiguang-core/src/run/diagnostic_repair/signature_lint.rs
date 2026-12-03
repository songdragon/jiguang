use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall},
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
    let (proof_index, failure) = current_failure(ledger, run, workspace, "quality")?;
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

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
}
