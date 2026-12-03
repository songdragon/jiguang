use std::path::{Component, Path};

use crate::ports::{ToolCall, ToolExchange};

use super::{Cause, DiagnosticRepair, confirmed_path};

const DIAGNOSTIC_START: &str = "error[E0425]: cannot find function `";

pub(super) fn from_failure(
    criterion: &str,
    proof_index: usize,
    failure: &ToolExchange,
    edits: &[ToolExchange],
) -> Option<DiagnosticRepair> {
    let output = &failure.result.output;
    let mut lines = output.lines();
    let description = lines.find(|line| line.starts_with("error[E"))?;
    let symbol = description
        .strip_prefix(DIAGNOSTIC_START)?
        .strip_suffix("` in this scope")?;
    if symbol.is_empty()
        || symbol.len() > 128
        || !symbol
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let (path, line) = relative_location(lines.next()?)?;
    if lines.any(|line| line.starts_with("error[E")) {
        return None;
    }
    let path = confirmed_path(path, edits)?.into();
    Some(DiagnosticRepair {
        path,
        hunk_line: line,
        diagnostic: description.into(),
        proof_index,
        cause: Cause::MissingFunction {
            symbol: symbol.into(),
            criterion: criterion.into(),
        },
    })
}

fn relative_location(location: &str) -> Option<(&Path, usize)> {
    let location = location.trim().strip_prefix("--> ")?;
    let (file_and_line, column) = location.rsplit_once(':')?;
    column.parse::<usize>().ok().filter(|column| *column > 0)?;
    let (file, line) = file_and_line.rsplit_once(':')?;
    let line = line.parse::<usize>().ok().filter(|line| *line > 0)?;
    let path = Path::new(file);
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
        .then_some((path, line))
}

pub(super) fn source_at<'a>(
    entry: &'a ToolExchange,
    path: &str,
    line: usize,
    symbol: &str,
) -> Option<&'a str> {
    let (read_path, _) = entry.file_version()?;
    let (_, source) = entry.result.output.split_once('\n')?;
    (matches!(entry.intent.call, ToolCall::ReadFile { .. })
        && read_path == path
        && source.len() <= 5 * 1024
        && !source.ends_with("[preview truncated]")
        && source.lines().any(|row| {
            let Some((number, text)) = row.split_once(" | ") else {
                return false;
            };
            number.parse::<usize>().ok() == Some(line)
                && text
                    .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .any(|part| part == symbol)
        }))
    .then_some(source)
}
