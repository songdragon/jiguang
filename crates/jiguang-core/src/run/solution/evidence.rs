//! Bind proposal citations to actual numbered source in successful tool receipts.
use crate::{
    event::Ledger,
    ports::{SourceAnchor, ToolCall, ToolExchange},
    solution::SourceEvidence,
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
    if change_plan::recent_file(source, path).and_then(ToolExchange::file_version)
        != Some((path, digest))
    {
        return Err(("read_execution_id", "This source version is stale. Read the same path again and refresh the receipt and SHA-256.".into()));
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
