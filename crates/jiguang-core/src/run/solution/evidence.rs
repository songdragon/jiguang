//! Bind proposal citations to actual numbered source in successful tool receipts.
use crate::{
    event::Ledger,
    ports::{SourceAnchor, ToolCall, ToolExchange},
    solution::SourceEvidence,
    tool_validation::{DiagnosticCode, ReadEvidence, ToolDiagnostic},
};

use super::change_plan;

pub(super) fn bind(
    ledger: &Ledger,
    evidence: &SourceEvidence,
) -> Result<SourceAnchor, (&'static str, String)> {
    let source = ledger.current_revision_source();
    let (receipt, path, digest) = source
        .iter()
        .find(|entry| entry.intent.execution_id == evidence.read_execution_id)
        .and_then(read_version)
        .ok_or_else(|| {
            (
                "read_execution_id",
                "Use the ID of a current successful read_file receipt.".into(),
            )
        })?;
    if evidence.path.as_deref().is_some_and(|given| given != path) {
        return Err((
            "path",
            format!("This receipt is for {path:?}. Match the path to the receipt."),
        ));
    }
    if evidence
        .sha256
        .as_deref()
        .is_some_and(|given| given != digest)
    {
        return Err((
            "sha256",
            format!("Copy the SHA-256 from this receipt: {digest}."),
        ));
    }
    if change_plan::recent_file_version(source, path) != Some(digest) {
        let line = complete_lines(receipt)
            .find(|(_, code)| code.contains(&evidence.symbol))
            .map_or(String::new(), |(number, _)| {
                format!(" near previous anchor line {number}")
            });
        return Err((
            "read_execution_id",
            format!(
                "This source version is stale. Read {path:?}{line} again and refresh the receipt and SHA-256."
            ),
        ));
    }
    let anchor = SourceAnchor {
        path: path.into(),
        sha256: digest.into(),
        symbol: evidence.symbol.clone(),
    };
    if !evidence.symbol.trim().is_empty()
        && complete_lines(receipt).any(|(_, code)| code.contains(&evidence.symbol))
        && change_plan::source_matches(source, &anchor)
    {
        return Ok(anchor);
    }
    Err(("symbol", literal_feedback(receipt, &evidence.symbol)))
}

fn read_version(entry: &ToolExchange) -> Option<(&ToolExchange, &str, &str)> {
    if !matches!(entry.intent.call, ToolCall::ReadFile { .. }) {
        return None;
    }
    let (path, digest) = entry.file_version()?;
    Some((entry, path, digest))
}

fn complete_lines(receipt: &ToolExchange) -> impl Iterator<Item = (usize, &str)> {
    let cut = receipt
        .result
        .output
        .strip_suffix("\n[preview truncated]")
        // The final line before the marker may end at the preview byte limit.
        .filter(|preview| !preview.ends_with('\n'))
        .and_then(|preview| preview.lines().next_back())
        .and_then(|line| line.split_once(" | "))
        .and_then(|(number, _)| number.parse::<usize>().ok());
    change_plan::numbered_lines(receipt).filter(move |(number, _)| Some(*number) != cut)
}

fn literal_feedback(receipt: &ToolExchange, supplied: &str) -> String {
    let mut message =
        "Quote an exact source fragment from a complete line in the cited read.".to_owned();
    let name = supplied.rsplit("::").next().unwrap_or_default().trim();
    if !name.is_empty() {
        let candidates: Vec<_> = complete_lines(receipt)
            .filter(|(_, code)| {
                code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .any(|token| token == name)
            })
            .map(|(line, code)| (line, code.trim()))
            .filter(|(_, code)| code.len() <= 100 && !code.chars().any(char::is_control))
            .take(2)
            .map(|(line, code)| format!("L{line} {}", serde_json::json!(code)))
            .collect();
        if !candidates.is_empty() {
            message.push_str(" Visible candidates: ");
            message.push_str(&candidates.join("; "));
            message.push('.');
            return message;
        }
    }
    message.push_str(" Use a focused read if the declaration is outside the visible lines.");
    message
}

pub(super) fn bind_diagnostic(
    ledger: &Ledger,
    citation: &SourceEvidence,
    index: usize,
) -> Result<SourceAnchor, ToolDiagnostic> {
    bind(ledger, citation).map_err(|(field, message)| {
        let at = |field| format!("solution.evidence[{index}].{field}");
        let issue = ToolDiagnostic::new(DiagnosticCode::InvalidSolutionField, at(field), message);
        let source = ledger.current_revision_source();
        let cited = source.iter().find(|entry| entry.intent.execution_id == citation.read_execution_id);
        if field == "read_execution_id" {
            let code = if cited.and_then(read_version).is_some() {
                DiagnosticCode::StaleReadReceipt
            } else {
                DiagnosticCode::UnknownReadReceipt
            };
            return ToolDiagnostic { code, ..issue };
        }
        let Some((receipt, path, sha)) = cited.and_then(read_version).filter(|_| field == "symbol") else {
            return issue;
        };
        let Some(candidate) = matching_read(source, path, sha, &citation.symbol) else {
            return issue;
        };
        let lines: Vec<_> = complete_lines(receipt).map(|(line, _)| line).collect();
        let scope = lines.first().zip(lines.last()).map_or_else(
            || "has no complete visible source lines".into(),
            |(first, last)| format!("covers complete visible lines {first}–{last}"),
        );
        let message = format!(
            "The cited read of {path:?} {scope}; the anchor is on line {}. Keep symbol, set read_execution_id to {:?}, and resubmit the complete solution.",
            candidate.start_line, candidate.read_execution_id
        );
        ToolDiagnostic {
            source: Some(Box::new(candidate)),
            ..ToolDiagnostic::new(DiagnosticCode::ReceiptScopeMismatch, at("read_execution_id"), message)
        }
    })
}

/// Select one occurrence, never a competing line or a receipt from another
/// file version. Newest wins when several successful reads prove that line.
fn matching_read(
    history: &[ToolExchange],
    path: &str,
    sha: &str,
    anchor: &str,
) -> Option<ReadEvidence> {
    if anchor.trim().is_empty() {
        return None;
    }
    let mut candidate: Option<ReadEvidence> = None;
    for (receipt, _, _) in history
        .iter()
        .rev()
        .filter_map(read_version)
        .filter(|(_, candidate_path, digest)| *candidate_path == path && *digest == sha)
    {
        for (line, text) in complete_lines(receipt).filter(|(_, text)| text.contains(anchor)) {
            if let Some(prior) = &candidate {
                if prior.start_line != line || prior.source.match_indices(anchor).count() != 1 {
                    return None;
                }
                continue;
            }
            if text.len() > 2048 || text.match_indices(anchor).count() != 1 {
                return None;
            }
            candidate = Some(ReadEvidence {
                read_execution_id: receipt.intent.execution_id.clone(),
                path: path.into(),
                sha256: sha.into(),
                start_line: line,
                end_line: line,
                source: text.into(),
            });
        }
    }
    candidate
}

pub(super) fn recent_evidence(ledger: &Ledger) -> Vec<ReadEvidence> {
    let history = ledger.current_revision_source();
    history
        .iter()
        .rev()
        .filter_map(read_version)
        .filter(|(_, path, digest)| {
            change_plan::recent_file_version(history, path) == Some(*digest)
        })
        .filter_map(|(receipt, path, sha)| {
            let mut lines = complete_lines(receipt).take(2);
            let (first, code) = lines.next()?;
            if code.len() > 512 {
                return None;
            }
            let mut view = ReadEvidence {
                read_execution_id: receipt.intent.execution_id.clone(),
                path: path.into(),
                sha256: sha.into(),
                start_line: first,
                end_line: first,
                source: code.into(),
            };
            if let Some((line, code)) = lines.next().filter(|(_, code)| code.len() <= 512) {
                view.source.push('\n');
                view.source.push_str(code);
                view.end_line = line;
            }
            Some(view)
        })
        .take(16)
        .collect()
}
