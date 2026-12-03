use std::path::Path;

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
};

use super::{Cause, DiagnosticRepair, Run, assertion::numbered_row, current_failure};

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
    let line = edit_line(history, last_edit, &change.path)?;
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
        cause: Cause::BehaviorAfterEdit,
    })
}

fn edit_line(history: &[ToolExchange], index: usize, path: &str) -> Option<usize> {
    let ToolCall::EditFile {
        version_id, edits, ..
    } = &history[index].intent.call
    else {
        return None;
    };
    let receipt = history.get(..index)?.get(version_id.checked_sub(1)?)?;
    if receipt.file_version()?.0 != path
        || !matches!(receipt.intent.call, ToolCall::ReadFile { .. })
    {
        return None;
    }
    let first = edits.first()?.old.lines().next()?;
    let mut matches = receipt
        .result
        .output
        .lines()
        .filter_map(numbered_row)
        .filter(|(_, text)| *text == first);
    let line = matches.next()?.0;
    matches.next().is_none().then_some(line)
}
