use std::path::Path;

use crate::{
    event::Ledger,
    ports::{ToolCall, ToolExchange, ToolStatus},
};

pub(super) fn next_check(ledger: &Ledger, tool_limit: u64) -> Option<ToolCall> {
    // Leave a slot for the model to act on the diagnostic.
    if tool_limit.saturating_sub(ledger.run_tools) <= 1 {
        return None;
    }
    let history = ledger.revision_history();
    ledger.task.acceptance_criteria.iter().find_map(|check| {
        let path = Path::new(check.after_write.as_deref()?);
        (wrote_path(history, path)
            && !history.iter().any(|entry| {
                entry.result.status != ToolStatus::Skipped
                    && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
            }))
        .then(|| ToolCall::Verify {
            criterion_id: check.id.clone(),
        })
    })
}

pub(super) fn wrote_path(history: &[ToolExchange], path: &Path) -> bool {
    history
        .iter()
        .flat_map(ToolExchange::confirmed_file_edits)
        .any(|change| {
            Path::new(&change.path) == path
                && change.before.as_deref() != Some(change.after.as_str())
        })
}
