use std::path::Path;

use crate::{
    ports::{ToolCall, ToolExchange},
    task::Task,
};

use super::{Cause, DiagnosticRepair, assertion::numbered_row, compiler_location};

pub(super) enum Kind {
    MissingFields,
    ArityMismatch,
}

impl Kind {
    pub(super) fn edit_guidance(&self) -> &'static str {
        match self {
            Self::MissingFields => {
                "Bind the missing fields and preserve the behavior required by the task. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::ArityMismatch => {
                "Reconcile the function definition with the call shown in the diagnostic and preserve the behavior required by the task. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
        }
    }
}

pub(super) fn from_failure(
    task: &Task,
    proof_index: usize,
    failure: &ToolExchange,
    history_before_check: &[ToolExchange],
) -> Option<DiagnosticRepair> {
    let mut lines = failure.result.output.lines();
    let description = lines.find(|line| line.starts_with("error[E"))?;
    let (caller, call_line) = compiler_location(lines.next()?)?;
    if !task.names_path(caller) || lines.clone().any(|line| line.starts_with("error[E")) {
        return None;
    }
    let edits = || {
        history_before_check
            .iter()
            .flat_map(ToolExchange::confirmed_file_edits)
            .filter(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
    };
    let (kind, path, line, diagnostic) = if missing_fields(description) {
        if !edits().any(|edit| edit.path.ends_with(".rs")) {
            return None;
        }
        (
            Kind::MissingFields,
            caller,
            call_line,
            description.to_owned(),
        )
    } else if description.starts_with("error[E0061]: ") {
        if !edits().any(|edit| Path::new(&edit.path) == caller) {
            return None;
        }
        let (callee, line, diagnostic) = arity_mismatch(description, lines)?;
        (Kind::ArityMismatch, callee, line, diagnostic)
    } else {
        return None;
    };
    if !task.names_path(path) {
        return None;
    }
    Some(DiagnosticRepair {
        path: path.to_str()?.into(),
        hunk_line: line,
        diagnostic,
        proof_index,
        cause: Cause::CompilerSite(kind),
    })
}

fn missing_fields(description: &str) -> bool {
    description
        .strip_prefix("error[E0027]: pattern does not mention field")
        .is_some_and(|fields| {
            fields.len() <= 256 && (fields.starts_with(" `") || fields.starts_with("s `"))
        })
}

fn arity_mismatch<'a>(
    description: &str,
    lines: impl Iterator<Item = &'a str>,
) -> Option<(&'a Path, usize, String)> {
    let mut lines = lines;
    let mut diagnostic = String::from(description);
    for (index, line) in lines.by_ref().enumerate() {
        if matches!(
            line.trim(),
            "note: function defined here" | "note: method defined here"
        ) {
            let (path, line) = compiler_location(lines.next()?)?;
            return Some((path, line, diagnostic));
        }
        if index < 9 && line.len() <= 200 {
            diagnostic.push('\n');
            diagnostic.push_str(line);
        }
    }
    None
}

pub(super) fn source_at<'a>(entry: &'a ToolExchange, path: &str, line: usize) -> Option<&'a str> {
    let (observed_path, _) = entry.file_version()?;
    let (_, source) = entry.result.output.split_once('\n')?;
    (observed_path == path
        && matches!(entry.intent.call, ToolCall::ReadFile { .. })
        && !source.ends_with("[preview truncated]")
        && source
            .lines()
            .filter_map(numbered_row)
            .any(|(number, _)| number == line))
    .then_some(source)
}
