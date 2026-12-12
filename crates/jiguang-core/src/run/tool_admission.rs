//! The two loops share tool admission and refusal accounting.
use std::collections::HashSet;

use crate::{
    event::{Ledger, ToolRejection},
    model::{
        MAX_TOOL_BATCH, ModelError, ModelErrorKind, ModelReply, ModelTurn, ProviderCall,
        ReplayScope,
    },
    ports::ToolCall,
    tool_validation::{DiagnosticCode, RejectedToolBatch, ToolDiagnostic},
};

/// Validate envelope identities separately from parameters. The provider
/// cannot receive a call-specific result for malformed or reused identities.
pub(super) fn admit(
    reply: &mut ModelReply,
    ledger: &Ledger,
    scope: ReplayScope<'_>,
) -> Result<bool, ModelError> {
    match &reply.turn {
        ModelTurn::RejectedTools { batch } => {
            validate_ids(
                batch.calls.len(),
                batch
                    .calls
                    .iter()
                    .filter_map(|call| call.provider_call.as_ref()),
                ledger,
                scope,
            )
            .map_err(|message| invalid(reply, message))?;
            if !batch.has_errors() {
                return Err(invalid(reply, "Rejected tool batch has no diagnostic."));
            }
            Ok(true)
        }
        turn => {
            let Some(calls) = turn.tool_requests() else {
                return Ok(false);
            };
            validate_ids(
                calls.len(),
                calls.iter().filter_map(|call| call.provider_call.as_ref()),
                ledger,
                scope,
            )
            .map_err(|message| invalid(reply, message))?;
            let failures = calls
                .iter()
                .enumerate()
                .filter_map(|(index, call)| {
                    check_arguments(&call.call, ledger).map(|issue| (index, issue))
                })
                .collect::<Vec<_>>();
            if failures.is_empty() {
                return Ok(false);
            }
            let mut batch = RejectedToolBatch::from_requests(calls);
            for (index, diagnostic) in failures {
                batch.native_replay &= diagnostic.code != DiagnosticCode::UnavailableTool;
                batch.reject(index, diagnostic);
            }
            reply.turn = ModelTurn::RejectedTools { batch };
            Ok(true)
        }
    }
}

/// Bind source edits to facts in the task ledger, before any batch is accepted.
pub(super) fn reject_unbound_edit(reply: &mut ModelReply, ledger: &Ledger) -> bool {
    let Some(calls) = reply.turn.tool_requests() else {
        return false;
    };
    let mut batch = None;
    for (index, request) in calls.iter().enumerate() {
        let ToolCall::ApplyPatch { edits } = &request.call else {
            continue;
        };
        for (edit_index, edit) in edits.iter().enumerate() {
            if let Some(diagnostic) =
                edit_precondition(ledger, &edit.path, &edit.expected_sha256, edit_index)
            {
                batch
                    .get_or_insert_with(|| RejectedToolBatch::from_requests(calls))
                    .reject(index, diagnostic);
            }
        }
    }
    if let Some(batch) = batch {
        reply.turn = ModelTurn::RejectedTools { batch };
        return true;
    }
    false
}

fn edit_precondition(
    ledger: &Ledger,
    path: &str,
    expected: &str,
    index: usize,
) -> Option<ToolDiagnostic> {
    let history = ledger.current_revision_source();
    let current = super::change_plan::recent_file_version(history, path);
    let read_matches = history
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions())
        .any(|entry| {
            matches!(entry.intent.call, ToolCall::ReadFile { .. })
                && entry.file_version() == Some((path, expected))
        });
    if current == Some(expected) && read_matches {
        return None;
    }
    let code = if current.is_some_and(|digest| digest != expected) {
        DiagnosticCode::StaleReadReceipt
    } else {
        DiagnosticCode::UnknownReadReceipt
    };
    Some(ToolDiagnostic::new(
        code,
        format!("edits[{index}].expected_sha256"),
        format!(
            "Read the current workspace file {path:?} and use that read's SHA-256 for this edit."
        ),
    ))
}

pub(super) fn validate_ids<'a>(
    len: usize,
    calls: impl Iterator<Item = &'a ProviderCall>,
    ledger: &Ledger,
    scope: ReplayScope<'_>,
) -> Result<(), &'static str> {
    if len == 0 || len > MAX_TOOL_BATCH {
        return Err("Model returned an empty or oversized tool batch.");
    }
    let mut ids = HashSet::new();
    for call in calls {
        if call.call_id.trim().is_empty() || !ids.insert(call.call_id.as_str()) {
            return Err("Model returned a missing or duplicate tool call ID.");
        }
    }
    if !ids.is_empty()
        && ledger.history.iter().any(|exchange| {
            exchange.intent.replay.as_ref().is_some_and(|replay| {
                replay.matches(scope) && ids.contains(replay.call.call_id.as_str())
            })
        })
    {
        return Err("Model reused a recorded tool call ID.");
    }
    Ok(())
}

fn invalid(reply: &ModelReply, message: &str) -> ModelError {
    ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message: message.into(),
        usage: reply.usage,
        retry_after_ms: None,
    }
}

fn check_arguments(call: &ToolCall, ledger: &Ledger) -> Option<ToolDiagnostic> {
    use DiagnosticCode::{InvalidArguments, UnavailableTool, UnknownCriterion};
    match call {
        ToolCall::RejectedCall { .. } | ToolCall::VerifyCommand { .. } => {
            Some(ToolDiagnostic::new(
                UnavailableTool,
                "",
                "Choose a tool from the current model-facing definitions.",
            ))
        }
        ToolCall::ReadFile { path, .. }
        | ToolCall::WriteFile { path, .. }
        | ToolCall::EditFile { path, .. }
            if path.trim().is_empty() =>
        {
            Some(ToolDiagnostic::new(
                InvalidArguments,
                "path",
                "Provide a nonempty workspace-relative file path.",
            ))
        }
        ToolCall::ReadArtifact { id, .. } | ToolCall::ReadMemory { id, .. }
            if id.trim().is_empty() =>
        {
            Some(ToolDiagnostic::new(
                InvalidArguments,
                "id",
                "Use an artifact ID from a tool result.",
            ))
        }
        ToolCall::ReadFile {
            start_line,
            end_line,
            ..
        }
        | ToolCall::ReadArtifact {
            start_line,
            end_line,
            ..
        }
        | ToolCall::ReadMemory {
            start_line,
            end_line,
            ..
        } => read_range(*start_line, *end_line),
        ToolCall::EditLines {
            start_line,
            end_line,
            ..
        } => line_range(Some(*start_line), Some(*end_line)),
        ToolCall::Search { query, .. } | ToolCall::SearchMemory { query }
            if query.is_empty() || query.contains('\n') =>
        {
            Some(ToolDiagnostic::new(
                InvalidArguments,
                "query",
                "Provide a nonempty, single-line literal search query.",
            ))
        }
        ToolCall::ApplyPatch { edits } if edits.is_empty() => Some(empty_edits()),
        ToolCall::EditFile { edits, .. } if edits.is_empty() => Some(empty_edits()),
        ToolCall::EditLineRanges { edits, .. } if edits.is_empty() => Some(empty_edits()),
        ToolCall::Verify { criterion_id } if ledger.task.criterion(criterion_id).is_none() => {
            let ids: Vec<_> = ledger
                .task
                .acceptance_criteria
                .iter()
                .map(|criterion| &criterion.id)
                .collect();
            Some(ToolDiagnostic::new(
                UnknownCriterion,
                "criterion_id",
                format!(
                    "Choose a registered criterion ID from {}.",
                    serde_json::json!(ids)
                ),
            ))
        }
        ToolCall::RunCommand { argv }
            if argv.first().is_none_or(|program| program.trim().is_empty()) =>
        {
            Some(ToolDiagnostic::new(
                InvalidArguments,
                "argv",
                "Supply a nonempty executable followed by its arguments. Use exact authorized argv.",
            ))
        }
        _ => None,
    }
}

fn empty_edits() -> ToolDiagnostic {
    ToolDiagnostic::new(
        DiagnosticCode::InvalidArguments,
        "edits",
        "Supply at least one actual replacement.",
    )
}

fn read_range(start: Option<usize>, end: Option<usize>) -> Option<ToolDiagnostic> {
    const MAX: usize = crate::ports::MAX_READ_LINES;
    let start_line = start.unwrap_or(1);
    line_range(start, end).or_else(|| {
        let end = end?;
        (end.saturating_sub(start_line) >= MAX).then(|| ToolDiagnostic::new(
            DiagnosticCode::InvalidRange,
            "end_line",
            format!(
                "Requested inclusive range {start_line}–{end}; the page limit is {MAX} lines. Use end_line <= {} and continue at the returned next_start_line.",
                start_line.saturating_add(MAX - 1)
            ),
        ))
    })
}

fn line_range(start: Option<usize>, end: Option<usize>) -> Option<ToolDiagnostic> {
    let field = match (start, end) {
        (Some(0), _) => "start_line",
        (_, Some(0)) => "end_line",
        (Some(start), Some(end)) if start > end => "end_line",
        _ => return None,
    };
    Some(ToolDiagnostic::new(
        DiagnosticCode::InvalidRange,
        field,
        "Use 1-based inclusive lines with start_line <= end_line.",
    ))
}

pub(super) fn check_turn(
    mut reply: ModelReply,
    ledger: &Ledger,
    scope: ReplayScope<'_>,
    check: impl FnOnce(ModelReply) -> Result<(ModelReply, bool), ModelError>,
) -> Result<(ModelReply, bool), ModelError> {
    if admit(&mut reply, ledger, scope)? {
        return Ok((reply, false));
    }
    let original = reply
        .turn
        .tool_requests()
        .map(RejectedToolBatch::from_requests);
    let assistant_replay = reply.assistant_replay.clone();
    check(reply)
        .or_else(|error| rejected(original, error, assistant_replay).map(|reply| (reply, false)))
}

fn rejected(
    original: Option<RejectedToolBatch>,
    error: ModelError,
    assistant_replay: Option<crate::model::ReplayRef>,
) -> Result<ModelReply, ModelError> {
    let Some(mut batch) = original.filter(|_| error.kind == ModelErrorKind::InvalidOutput) else {
        return Err(error);
    };
    batch.reject_batch(ToolDiagnostic::new(
        DiagnosticCode::Preconditions,
        "",
        error.message,
    ));
    Ok(ModelReply {
        turn: ModelTurn::RejectedTools { batch },
        usage: error.usage,
        assistant_replay,
    })
}

pub(super) fn settlement(
    reply: &ModelReply,
    scope: ReplayScope<'_>,
    native_enabled: bool,
) -> Option<Box<ToolRejection>> {
    let ModelTurn::RejectedTools { batch } = &reply.turn else {
        return None;
    };
    let mut batch = batch.clone();
    batch.native_replay &= native_enabled;
    Some(Box::new(ToolRejection {
        batch,
        assistant_replay: reply.assistant_replay.clone(),
        replay_version: scope.version,
        replay_client: scope.client.into(),
    }))
}

pub(super) fn stop(ledger: &Ledger) -> Option<(super::RunOutcome, String)> {
    ledger
        .tool_recovery
        .stop_reason()
        .map(|reason| (super::RunOutcome::ProgressStalled, reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_pagination_allows_handoff_ranges_and_reports_the_actual_public_limit() {
        assert!(read_range(Some(1), Some(200)).is_none());
        assert!(read_range(Some(200), Some(340)).is_none());
        assert!(read_range(Some(200), Some(699)).is_none());
        let diagnostic = read_range(Some(200), Some(700)).unwrap();
        assert_eq!(diagnostic.field, "end_line");
        assert_eq!(diagnostic.code, DiagnosticCode::InvalidRange);
        assert!(diagnostic.message.contains("200–700"));
        assert!(diagnostic.message.contains("500"));
        assert!(diagnostic.message.contains("699"));
        assert!(diagnostic.message.contains("next_start_line"));
    }
}
