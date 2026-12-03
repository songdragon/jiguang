use std::{collections::BTreeSet, path::Path};

use crate::{
    ports::{ToolCall, ToolExchange},
    task::Task,
};

use super::{Cause, DiagnosticRepair, assertion::numbered_row, compiler_location};

pub(super) enum Kind {
    MissingFields,
    ArityMismatch,
    ArgumentTypeMismatch,
    MissingMethod { receiver: String },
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
            Self::ArgumentTypeMismatch => {
                "Reconcile the argument type with the call shown in the diagnostic. Trace the argument through the implementation against the original contract, including where validation, selection and ordering are stated. Repair type and resulting behavior in the target file. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::MissingMethod { .. } => {
                "Implement the missing method on the shown type. Use the original task and call site to determine its behavior. Reuse the storage or data access conventions in the observed source. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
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
    } else {
        if !edits().any(|edit| Path::new(&edit.path) == caller) {
            return None;
        }
        related_definition(task, description, lines, history_before_check)?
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

fn related_definition<'a>(
    task: &Task,
    description: &'a str,
    lines: impl Iterator<Item = &'a str> + Clone,
    history: &'a [ToolExchange],
) -> Option<(Kind, &'a Path, usize, String)> {
    if let Some(kind) = argument_mismatch(description, lines.clone()) {
        let (callee, line, diagnostic) = reported_definition(description, lines)?;
        return Some((kind, callee, line, diagnostic));
    }
    let receiver = missing_method_receiver(description)?;
    if lines.clone().any(|line| {
        line.contains("implemented but not in scope")
            || line.contains("trait bounds were not satisfied")
    }) {
        return None;
    }
    let (path, line) = observed_impl(task, history, receiver)?;
    let diagnostic = std::iter::once(description)
        .chain(lines.take(5).filter(|line| line.len() <= 250))
        .collect::<Vec<_>>()
        .join("\n");
    Some((
        Kind::MissingMethod {
            receiver: receiver.into(),
        },
        path,
        line,
        diagnostic,
    ))
}

fn argument_mismatch<'a>(description: &str, lines: impl Iterator<Item = &'a str>) -> Option<Kind> {
    if description.starts_with("error[E0061]: ") {
        return Some(Kind::ArityMismatch);
    }
    (description == "error[E0308]: mismatched types"
        && lines.take(10).any(|line| {
            line.contains("arguments to this method are incorrect")
                || line.contains("arguments to this function are incorrect")
        }))
    .then_some(Kind::ArgumentTypeMismatch)
}

fn missing_fields(description: &str) -> bool {
    description
        .strip_prefix("error[E0027]: pattern does not mention field")
        .is_some_and(|fields| {
            fields.len() <= 256 && (fields.starts_with(" `") || fields.starts_with("s `"))
        })
}

fn missing_method_receiver(description: &str) -> Option<&str> {
    let (_, receiver) = description
        .strip_prefix("error[E0599]: no method named `")?
        .split_once("` found for reference `&")?;
    let receiver = receiver.strip_suffix("` in the current scope")?;
    let mut bytes = receiver.bytes();
    (receiver.len() <= 100
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    .then_some(receiver)
}

fn observed_impl<'a>(
    task: &Task,
    history: &'a [ToolExchange],
    receiver: &str,
) -> Option<(&'a Path, usize)> {
    let declaration = format!("impl {receiver} {{");
    let mut locations = BTreeSet::new();
    for entry in history {
        let Some((path, _)) = entry.file_version() else {
            continue;
        };
        let path = Path::new(path);
        if !matches!(entry.intent.call, ToolCall::ReadFile { .. })
            || path.extension().is_none_or(|ext| ext != "rs")
            || !task.names_path(path)
        {
            continue;
        }
        locations.extend(
            entry
                .result
                .output
                .lines()
                .filter_map(numbered_row)
                .filter_map(|(line, text)| (text.trim() == declaration).then_some((path, line))),
        );
    }
    let mut sites = locations.into_iter();
    let site = sites.next()?;
    sites.next().is_none().then_some(site)
}

fn reported_definition<'a>(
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

pub(super) fn source_at<'a>(
    entry: &'a ToolExchange,
    path: &str,
    line: usize,
    kind: Option<&Kind>,
) -> Option<&'a str> {
    let (observed_path, _) = entry.file_version()?;
    let (_, source) = entry.result.output.split_once('\n')?;
    (observed_path == path
        && matches!(entry.intent.call, ToolCall::ReadFile { .. })
        && !source.ends_with("[preview truncated]")
        && source
            .lines()
            .filter_map(numbered_row)
            .any(|(number, text)| {
                number == line
                    && match kind {
                        Some(Kind::MissingMethod { receiver }) => {
                            text.trim() == format!("impl {receiver} {{")
                        }
                        _ => true,
                    }
            }))
    .then_some(source)
}

pub(super) fn related_source<'a>(
    history: &'a [ToolExchange],
    path: &str,
    version: usize,
    implementation: usize,
) -> Option<&'a str> {
    let (_, digest) = history.get(version.checked_sub(1)?)?.file_version()?;
    history.iter().rev().find_map(|entry| {
        let ToolCall::ReadFile {
            start_line: Some(start),
            ..
        } = &entry.intent.call
        else {
            return None;
        };
        (entry.file_version() == Some((path, digest))
            && *start > implementation.saturating_add(36))
        .then_some(())?;
        let (_, source) = entry.result.output.split_once('\n')?;
        let end = source.len().min(2304);
        let boundary = source.as_bytes()[..end]
            .iter()
            .rposition(|byte| *byte == b'\n')?;
        Some(&source[..boundary])
    })
}
