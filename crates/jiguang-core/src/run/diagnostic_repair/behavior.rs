use std::{collections::BTreeSet, path::Path};

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
};

use super::{
    Cause, DiagnosticRepair, Run,
    assertion::{numbered_row, observed_source},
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
    let compile = ledger.task.criterion("compile")?;
    let history = ledger.history.get(..proof_index)?;
    let last_edit = history
        .iter()
        .rposition(ToolExchange::may_change_workspace)?;
    let change = history[last_edit].confirmed_single_file_edit()?;
    if !ledger.task.names_path(Path::new(&change.path))
        || !ledger.history[last_edit + 1..].iter().rev().find(|entry| {
            matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
                && entry.result.status != ToolStatus::Skipped
        }).and_then(|entry| entry.result.verification_evidence.as_deref()).is_some_and(|proof| {
            proof.criterion_id == compile.id && proof.argv == compile.argv
                && proof.task_revision == run.task_revision && proof.exit_code == Some(0)
                && proof.before == *workspace && proof.after.as_ref() == Some(workspace)
        })
    {
        return None;
    }
    let (line, changed_lines) = edit_line(history, last_edit, &change.path)?;
    let output = &failed.result.output;
    let mut offset = output.len().saturating_sub(1536);
    while !output.is_char_boundary(offset) {
        offset += 1;
    }
    Some(DiagnosticRepair {
        path: change.path.clone(),
        hunk_line: line,
        diagnostic: output[offset..].to_owned(),
        proof_index,
        cause: Cause::BehaviorAfterEdit { changed_lines },
    })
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
