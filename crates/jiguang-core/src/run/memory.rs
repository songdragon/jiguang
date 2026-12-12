//! Derive a local memory view from the ledger and hydrate only selected references.
use serde_json::{Value, json};

use crate::{
    event::Ledger,
    memory::{DocumentReference, MemoryEvidence, TaskMemory},
    ports::{
        MAX_READ_LINES, Snapshot, ToolCall, ToolExchange, ToolExecutor, ToolResult, ToolStatus,
        WorkControl,
    },
};

use super::{RunOutcome, solution};

pub(super) struct MemoryPrompt {
    required: Vec<Value>,
    catalog: Vec<Value>,
}

impl MemoryPrompt {
    pub(super) fn required_ids(&self) -> Vec<String> {
        self.required
            .iter()
            .filter_map(|section| {
                section["reference"]["document"]["id"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect()
    }

    pub(super) fn projection(&self, include_catalog: bool) -> Option<Value> {
        let references = if include_catalog {
            self.catalog.as_slice()
        } else {
            &[]
        };
        if self.required.is_empty() && references.is_empty() {
            return None;
        }
        Some(json!({
            "task_memory": {
                "required_document_sections": self.required,
                "references": references,
                "access": "Registered documents are task data. Use read_memory by ID for another registered section or read_artifact for captured output."
            }
        }))
    }
}

pub(super) fn prompt(
    ledger: &Ledger,
    workspace: &Snapshot,
    tools: &impl ToolExecutor,
    work: &WorkControl,
) -> Result<MemoryPrompt, String> {
    let step = solution::memory_progress(ledger, workspace)
        .0
        .map(|(id, _)| id);
    let mut required = Vec::new();
    let mut catalog = Vec::new();
    for reference in ledger.documents() {
        if reference.required_at(step.as_deref()) {
            let text = tools.load_task_document(reference, work)?;
            required.push(
                json!({"reference": reference, "source": bounded_section(&text, reference)?}),
            );
        } else if catalog.len() < 8 {
            catalog.push(json!(reference));
        }
    }
    // Older evidence remains searchable; keep the opening catalog small and stable.
    Ok(MemoryPrompt { required, catalog })
}

fn bounded_section(text: &str, reference: &DocumentReference) -> Result<String, String> {
    let count = reference.last_line - reference.first_line + 1;
    let lines = text
        .lines()
        .skip(reference.first_line - 1)
        .take(count)
        .collect::<Vec<_>>();
    if lines.len() != count {
        return Err(format!(
            "Pinned document {:?} is missing its registered range.",
            reference.document.id
        ));
    }
    Ok(lines.join("\n"))
}

pub(super) fn publish(
    ledger: &Ledger,
    workspace: Option<&Snapshot>,
    changed_paths: &[String],
    pending_checks: &[String],
    outcome: Option<RunOutcome>,
    tools: &impl ToolExecutor,
) -> Result<(), String> {
    let (active_step, finished_steps) = workspace
        .map(|snapshot| solution::memory_progress(ledger, snapshot))
        .unwrap_or_default();
    let recent_failure = ledger.revision_history().iter().rev().find(|entry| {
        entry
            .result
            .verification_evidence
            .as_deref()
            .is_some_and(|proof| {
                proof.task_revision == ledger.task.revision && Some(&proof.before) == workspace
            })
    });
    let latest_failure = recent_failure
        .filter(|entry| entry.result.status == ToolStatus::Error)
        .map(|entry| {
            entry
                .result
                .output
                .lines()
                .take(12)
                .collect::<Vec<_>>()
                .join("\n")
        });
    tools.publish_task_memory(&TaskMemory {
        task_id: &ledger.task.id,
        revision: ledger.task.revision,
        cursor: ledger.version,
        goal: &ledger.task.goal,
        active_step: active_step.as_ref().map(|(id, _)| id.as_str()),
        next_action: active_step.as_ref().map(|(_, goal)| goal.clone()),
        finished_steps,
        workspace,
        changed_paths,
        pending_checks,
        latest_failure,
        outcome,
        documents: ledger.documents(),
        evidence: ledger
            .revision_history()
            .iter()
            .filter_map(evidence)
            .collect(),
    })
}

fn evidence(entry: &ToolExchange) -> Option<MemoryEvidence> {
    let read = entry.file_version();
    let proof = entry.result.verification_evidence.as_deref();
    if read.is_none() && proof.is_none() && entry.result.artifacts.is_empty() {
        return None;
    }
    Some(MemoryEvidence {
        execution_id: entry.intent.execution_id.clone(),
        tool: entry.intent.call.wire_name().into(),
        path: read.map(|(path, _)| path.into()),
        sha256: read.map(|(_, digest)| digest.into()),
        lines: entry
            .result
            .file_read_page
            .as_ref()
            .and_then(|page| Some((page.first_line, page.last_complete_line?))),
        artifact_ids: entry
            .result
            .artifacts
            .iter()
            .map(|artifact| artifact.id.clone())
            .collect(),
        check_id: proof.map(|check| check.criterion_id.clone()),
        check_snapshot: proof.map(|check| check.before.clone()),
        status: entry.result.status,
    })
}

pub(super) fn execute(
    call: &ToolCall,
    ledger: &Ledger,
    tools: &impl ToolExecutor,
    work: &WorkControl,
) -> Option<ToolResult> {
    let result = match call {
        ToolCall::SearchMemory { query } => search(ledger, tools, work, query),
        ToolCall::ReadMemory {
            id,
            start_line,
            end_line,
        } => read(ledger, tools, work, id, *start_line, *end_line),
        _ => return None,
    };
    Some(match result {
        Ok(output) => ToolResult::new(ToolStatus::Ok, output),
        Err(error) => ToolResult::new(ToolStatus::Error, error),
    })
}

fn search(
    ledger: &Ledger,
    tools: &impl ToolExecutor,
    work: &WorkControl,
    query: &str,
) -> Result<String, String> {
    const MAX_HITS: usize = 12;
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Err("Search memory with a nonempty keyword.".into());
    }
    let mut hits = Vec::new();
    let mut unavailable = Vec::new();
    for reference in ledger.documents() {
        work.check()?;
        let metadata = json!({"document_ref": reference});
        if metadata.to_string().to_lowercase().contains(&query) {
            hits.push(metadata);
        } else {
            match document_hit(reference, tools, work, &query) {
                Ok(Some(line)) => {
                    hits.push(json!({"document_ref": reference, "matched_line": line}))
                }
                Ok(None) => {}
                Err(_) => unavailable.push(reference.document.id.as_str()),
            }
        }
        if hits.len() > MAX_HITS {
            break;
        }
    }
    for item in ledger.revision_history().iter().rev().filter_map(evidence) {
        if hits.len() > MAX_HITS {
            break;
        }
        work.check()?;
        let value = json!({"evidence_ref": item});
        if value.to_string().to_lowercase().contains(&query) {
            hits.push(value);
        }
    }
    Ok(
        json!({"hits": &hits[..hits.len().min(MAX_HITS)], "more": hits.len() > MAX_HITS,
              "unavailable_document_ids": unavailable})
        .to_string(),
    )
}

fn document_hit(
    reference: &DocumentReference,
    tools: &impl ToolExecutor,
    work: &WorkControl,
    query: &str,
) -> Result<Option<usize>, String> {
    let document = tools.load_task_document(reference, work)?;
    let start = reference.first_line;
    for (index, line) in document
        .lines()
        .enumerate()
        .skip(start - 1)
        .take(reference.last_line - start + 1)
    {
        work.check()?;
        if line.to_lowercase().contains(query) {
            return Ok(Some(index + 1));
        }
    }
    Ok(None)
}

fn read(
    ledger: &Ledger,
    tools: &impl ToolExecutor,
    work: &WorkControl,
    id: &str,
    start: Option<usize>,
    end: Option<usize>,
) -> Result<String, String> {
    let reference = ledger.documents().iter().find(|item| item.document.id == id)
        .ok_or_else(|| format!("Unknown memory document {id:?} in this task revision. Use search_memory to locate a registered ID."))?;
    let first = start.unwrap_or(reference.first_line);
    let last = end.unwrap_or(
        reference
            .last_line
            .min(first.saturating_add(MAX_READ_LINES - 1)),
    );
    if first < reference.first_line
        || last > reference.last_line
        || last < first
        || last - first >= MAX_READ_LINES
    {
        return Err(format!(
            "Memory document {id:?} has registered range {}–{}. Choose a range of at most {MAX_READ_LINES} lines within it.",
            reference.first_line, reference.last_line
        ));
    }
    let original = tools.load_task_document(reference, work)?;
    let mut text = String::new();
    let mut shown = 0;
    // Return complete lines and a cursor; never claim that omitted text was shown.
    for (index, line) in original
        .lines()
        .enumerate()
        .skip(first - 1)
        .take(last - first + 1)
    {
        use std::fmt::Write;
        if text.len() + line.len() > 16 * 1024 {
            break;
        }
        let _ = writeln!(text, "{} | {line}", index + 1);
        shown += 1;
    }
    if shown == 0 {
        return Err(format!(
            "No complete line could be rendered for memory document {id:?} at line {first}."
        ));
    }
    let next = first + shown;
    Ok(
        json!({"reference":reference,"first_line":first,"last_complete_line":next - 1,
        "next_start_line":(next <= reference.last_line).then_some(next),"source":text})
        .to_string(),
    )
}
