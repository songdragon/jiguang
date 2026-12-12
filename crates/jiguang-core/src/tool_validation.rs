//! Shared model-facing tool diagnostics. Rejected calls are never executable.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    model::{ProviderCall, ToolRequest},
    ports::ToolCall,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    InvalidJson,
    InvalidArguments,
    UnavailableTool,
    InvalidRange,
    UnknownCriterion,
    Preconditions,
    UnknownReadReceipt,
    ReceiptScopeMismatch,
    StaleReadReceipt,
    FileVersionConflict,
    AmbiguousPatchAnchor,
    InvalidSolutionField,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDiagnostic {
    pub code: DiagnosticCode,
    /// Argument path for display, relative to the provider's input object.
    pub field: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Box<ReadEvidence>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadEvidence {
    pub read_execution_id: String,
    pub path: String,
    pub sha256: String,
    pub start_line: usize,
    pub end_line: usize,
    pub source: String,
}

impl ToolDiagnostic {
    pub fn new(code: DiagnosticCode, field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            field: field.into(),
            message: message.into(),
            source: None,
        }
    }

    pub(crate) fn display(&self) -> String {
        if self.field.is_empty() {
            return self.message.clone();
        }
        format!("{}: {}", self.field, self.message)
    }
}

/// The original call and any issues attributed to it. A sibling with no issues
/// is skipped, since validation admits or rejects the complete batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedCall {
    pub name: String,
    pub diagnostics: Vec<ToolDiagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_call: Option<ProviderCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

impl From<&ToolRequest> for RejectedCall {
    fn from(request: &ToolRequest) -> Self {
        let provider_call = request.provider_call.clone();
        Self {
            name: request.call.wire_name().into(),
            diagnostics: Vec::new(),
            draft: provider_call
                .is_none()
                .then(|| serde_json::to_string(&request.call).expect("ToolCall is serializable")),
            provider_call,
        }
    }
}

pub(crate) const PROJECTED_ISSUES: usize = 8;

impl RejectedCall {
    pub(crate) fn portable_arguments(&self) -> String {
        const LIMIT: usize = 64 * 1024;
        let arguments = self
            .provider_call
            .as_ref()
            .map(|call| call.arguments.as_str())
            .or(self.draft.as_deref())
            .unwrap_or_default();
        if arguments.len() > LIMIT {
            let mut end = LIMIT;
            while !arguments.is_char_boundary(end) {
                end -= 1;
            }
            return format!("{}\n[arguments truncated]", &arguments[..end]);
        }
        arguments.into()
    }

    pub(crate) fn message(&self) -> String {
        let mut message = self
            .diagnostics
            .iter()
            .take(PROJECTED_ISSUES)
            .map(ToolDiagnostic::display)
            .collect::<Vec<_>>()
            .join("\n");
        let omitted = self.diagnostics.len().saturating_sub(PROJECTED_ISSUES);
        if omitted > 0 {
            message.push_str(&format!("\n{omitted} more diagnostics remain."));
        }
        message
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedToolBatch {
    pub calls: Vec<RejectedCall>,
    /// False when the original call is identifiable but cannot be safely encoded
    /// as native history (e.g. invalid JSON or an unavailable tool).
    pub native_replay: bool,
}

impl RejectedToolBatch {
    pub(crate) fn from_requests(requests: &[ToolRequest]) -> Self {
        Self {
            calls: requests.iter().map(RejectedCall::from).collect(),
            native_replay: true,
        }
    }

    pub(crate) fn reject(&mut self, index: usize, diagnostic: ToolDiagnostic) {
        self.calls[index].diagnostics.push(diagnostic);
    }

    pub(crate) fn has_errors(&self) -> bool {
        self.calls.iter().any(|call| !call.diagnostics.is_empty())
    }

    pub(crate) fn reject_batch(&mut self, diagnostic: ToolDiagnostic) {
        if let Some(first) = self.calls.first_mut() {
            first.diagnostics.push(diagnostic);
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Operation {
    tool: String,
    path: Option<String>,
}

impl Operation {
    fn rejected(tool: &str, arguments: &str, diagnostics: &[ToolDiagnostic]) -> Self {
        let input = serde_json::from_str::<serde_json::Value>(arguments).ok();
        let wrong_path = diagnostics
            .iter()
            .any(|issue| issue.field == "path" || issue.field.ends_with(".path"));
        let path = input
            .as_ref()
            .filter(|_| !wrong_path)
            .and_then(|input| input["path"].as_str())
            .map(str::to_owned);
        Self {
            tool: operation_name(tool).into(),
            path,
        }
    }

    fn matches(&self, call: &ToolCall) -> bool {
        let path = match call {
            ToolCall::ReadFile { path, .. }
            | ToolCall::WriteFile { path, .. }
            | ToolCall::EditFile { path, .. } => Some(path.as_str()),
            ToolCall::Search { path, .. } | ToolCall::ListFiles { path } => path.as_deref(),
            _ => None,
        };
        operation_name(call.wire_name()) == self.tool
            && self
                .path
                .as_deref()
                .is_none_or(|expected| Some(expected) == path)
    }
}

fn operation_name(name: &str) -> &str {
    if name == "create_file" {
        "write_file"
    } else {
        name
    }
}

pub(crate) fn source_write(tool: &str) -> bool {
    matches!(
        tool,
        "apply_patch"
            | "write_file"
            | "create_file"
            | "edit_file"
            | "edit_lines"
            | "edit_line_ranges"
    )
}

fn obligation(tool: &str) -> &str {
    if source_write(tool) {
        "source_write"
    } else {
        tool
    }
}

type Issue = (DiagnosticCode, String);

#[derive(Default)]
struct Correction {
    seen: Vec<BTreeSet<Issue>>,
    stagnant: usize,
}

impl Correction {
    fn observe(&mut self, obligation: &str, issues: BTreeSet<Issue>, feedback_provided: bool) {
        if let Some(prior) = self.seen.last().filter(|_| feedback_provided) {
            // Evidence and steps can change array indices after a correction.
            // A new low still narrows the repair even when field paths move.
            let fewer_solution_issues = obligation == "submit_solution"
                && self.seen.iter().all(|seen| issues.len() < seen.len());
            if (fewer_solution_issues || narrowed(prior, &issues)) && !self.seen.contains(&issues) {
                self.stagnant = 0;
            } else {
                self.stagnant += 1;
            }
        }
        if self.seen.len() == 7 {
            self.seen.remove(0);
        }
        self.seen.push(issues);
    }
}

fn narrowed(prior: &BTreeSet<Issue>, current: &BTreeSet<Issue>) -> bool {
    if current.len() < prior.len() && current.is_subset(prior) {
        return true;
    }
    current.len() <= prior.len()
        && current.iter().all(|(code, field)| {
            prior.contains(&(*code, field.clone()))
                || (*code == DiagnosticCode::ReceiptScopeMismatch
                    && prior.contains(&(DiagnosticCode::UnknownReadReceipt, field.clone())))
        })
        && current != prior
}

#[derive(Default)]
pub(crate) struct RecoveryProgress {
    active_batch: Option<String>,
    offered_batch: Option<String>,
    operations: BTreeSet<Operation>,
    obligations: BTreeMap<String, Correction>,
    failed_revisions: usize,
    corrected_without_verification: bool,
    verified_checks: BTreeSet<String>,
    verified_outcomes: BTreeSet<String>,
}

impl RecoveryProgress {
    pub(crate) fn active_batch(&self) -> Option<&str> {
        self.active_batch.as_deref()
    }

    pub(crate) fn request_started(&mut self, batch: Option<String>) {
        self.offered_batch = batch.filter(|id| Some(id.as_str()) == self.active_batch());
    }

    pub(crate) fn observe(&mut self, id: &str, batch: &RejectedToolBatch) {
        let feedback_provided = self.offered_batch.take().is_some();
        let earlier_correction = std::mem::take(&mut self.corrected_without_verification);
        self.failed_revisions += usize::from(feedback_provided || earlier_correction);
        self.active_batch = Some(id.into());
        let mut by_obligation: BTreeMap<&str, BTreeSet<Issue>> = BTreeMap::new();
        self.operations.clear();
        for call in batch
            .calls
            .iter()
            .filter(|call| !call.diagnostics.is_empty())
        {
            self.operations.insert(Operation::rejected(
                &call.name,
                &call.portable_arguments(),
                &call.diagnostics,
            ));
            by_obligation
                .entry(obligation(&call.name))
                .or_default()
                .extend(
                    call.diagnostics
                        .iter()
                        .map(|issue| (issue.code, issue.field.clone())),
                );
        }
        for (name, issues) in by_obligation {
            self.obligations.entry(name.into()).or_default().observe(
                name,
                issues,
                feedback_provided,
            );
        }
    }

    pub(crate) fn succeeded(&mut self, call: &ToolCall) {
        let count = self.operations.len();
        self.operations.retain(|operation| !operation.matches(call));
        if self.operations.len() < count {
            self.obligations.remove(obligation(call.wire_name()));
            self.corrected_without_verification |= self.offered_batch.take().is_some();
        }
        if self.operations.is_empty() {
            self.active_batch = None;
        }
    }

    pub(crate) fn verified(&mut self, criterion: Option<&str>, outcomes: Vec<String>) {
        let prior = self.verified_outcomes.len();
        self.verified_outcomes.extend(outcomes);
        let new_check = criterion.is_some_and(|id| self.verified_checks.insert(id.into()));
        if new_check || self.verified_outcomes.len() > prior {
            self.active_batch = None;
            self.operations.clear();
            self.obligations.clear();
            self.failed_revisions = 0;
            self.corrected_without_verification = false;
        }
    }

    pub(crate) fn stop_reason(&self) -> Option<String> {
        if self.failed_revisions >= 6 {
            return Some(
                "Six correction requests failed without a new verified outcome or required check."
                    .into(),
            );
        }
        self.obligations.iter().find_map(|(name, progress)| {
            (progress.stagnant >= 2).then(|| format!(
                "Tool arguments did not converge for {name}: two correction requests without progress. See the rejected tool results."
            ))
        })
    }
}

/// The set of tools known to the model-facing wire protocol. Request-specific
/// availability and all permissions are still checked by the runner.
pub fn is_model_tool(name: &str) -> bool {
    crate::tool_specs::TOOLS
        .iter()
        .chain(crate::tool_specs::MEMORY_TOOLS.iter())
        .any(|tool| tool.name == name)
        || matches!(
            name,
            "list_files"
                | "create_file"
                | "plan_change"
                | "edit_file"
                | "edit_lines"
                | "edit_line_ranges"
                | "submit_solution"
        )
}

fn argument_schema(name: &str) -> Option<serde_json::Value> {
    use crate::{profile::ProfileId, tool_specs::*};
    use serde_json::json;
    let mut schema = match name {
        "submit_solution" => crate::solution::spec().parameters,
        "create_file" => create_file_tool().parameters,
        "plan_change" => plan_change_tool().parameters,
        "edit_file" => versioned_edit_tool().parameters,
        "list_files" => ProfileId::BaselineV1.list_files_tool().parameters,
        EDIT_LINES_TOOL | EDIT_LINE_RANGES_TOOL => {
            let line_edit = json!({"type":"object", "additionalProperties":false,
                "required":["start_line","end_line","new"],
                "properties":{"start_line":{"type":"integer"},"end_line":{"type":"integer"},"new":{"type":"string"}}});
            let mut schema = line_edit.clone();
            if name == EDIT_LINE_RANGES_TOOL {
                schema = json!({"type":"object","additionalProperties":false,"required":["edits"],
                    "properties":{"edits":{"type":"array","items":line_edit}}});
            }
            schema["properties"]["version_id"] = json!({"type":"integer"});
            schema["required"].as_array_mut()?.push(json!("version_id"));
            schema
        }
        _ => TOOLS
            .iter()
            .chain(MEMORY_TOOLS.iter())
            .find(|tool| tool.name == name)?
            .parameters
            .clone(),
    };
    // Nullable defaults have historically been optional on the wire.
    match name {
        "read_file" | "write_file" => schema["required"] = json!(["path"]),
        "read_artifact" | "read_memory" => schema["required"] = json!(["id"]),
        "search" => schema["required"] = json!(["query"]),
        _ => {}
    }
    if name == "write_file" {
        schema["required"] = json!(["path", "contents"]);
    }
    Some(schema)
}

/// Supply diagnostics from the same definitions used to advertise tools. This
/// explains a failed strict decode and leaves accepted legacy aliases intact.
pub fn argument_diagnostics(
    name: &str,
    value: &serde_json::Value,
    fallback: &str,
) -> Vec<ToolDiagnostic> {
    let mut issues = Vec::new();
    if let Some(schema) = argument_schema(name) {
        crate::solution::diagnose(value, &schema, "", &mut issues);
    }
    if issues.is_empty() {
        return vec![ToolDiagnostic::new(
            DiagnosticCode::InvalidArguments,
            "",
            fallback,
        )];
    }
    issues
        .into_iter()
        .map(|issue| {
            let (field, message) = issue.split_once(": ").unwrap_or(("", &issue));
            ToolDiagnostic::new(DiagnosticCode::InvalidArguments, field, message)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reject(progress: &mut RecoveryProgress, id: &str, tool: &str, path: &str, offer: bool) {
        let offered = offer
            .then(|| progress.active_batch().map(str::to_owned))
            .flatten();
        progress.request_started(offered);
        progress.observe(
            id,
            &RejectedToolBatch {
                native_replay: false,
                calls: vec![RejectedCall {
                    name: tool.into(),
                    draft: Some(serde_json::json!({ "path": path }).to_string()),
                    provider_call: None,
                    diagnostics: vec![ToolDiagnostic::new(DiagnosticCode::Preconditions, "", id)],
                }],
            },
        );
    }

    fn reject_solution(
        progress: &mut RecoveryProgress,
        id: &str,
        issues: &[(DiagnosticCode, &str)],
    ) {
        progress.request_started(progress.active_batch().map(str::to_owned));
        progress.observe(
            id,
            &RejectedToolBatch {
                native_replay: true,
                calls: vec![RejectedCall {
                    name: "submit_solution".into(),
                    draft: None,
                    provider_call: None,
                    diagnostics: issues
                        .iter()
                        .map(|(code, field)| {
                            ToolDiagnostic::new(*code, *field, "Repair this field.")
                        })
                        .collect(),
                }],
            },
        );
    }

    #[test]
    fn fewer_solution_issues_make_progress_when_evidence_indices_change() {
        use DiagnosticCode::{InvalidSolutionField, ReceiptScopeMismatch, UnknownReadReceipt};

        let mut progress = RecoveryProgress::default();
        reject_solution(
            &mut progress,
            "25",
            &[
                (UnknownReadReceipt, "solution.evidence[0].read_execution_id"),
                (InvalidSolutionField, "solution.steps[0].behavior"),
                (
                    ReceiptScopeMismatch,
                    "solution.evidence[2].read_execution_id",
                ),
            ],
        );
        reject_solution(
            &mut progress,
            "26",
            &[
                (UnknownReadReceipt, "solution.evidence[7].read_execution_id"),
                (InvalidSolutionField, "solution.steps[1].behavior"),
            ],
        );
        let remaining = [(
            ReceiptScopeMismatch,
            "solution.evidence[5].read_execution_id",
        )];
        reject_solution(&mut progress, "27", &remaining);
        assert_eq!(progress.failed_revisions, 2);
        assert_eq!(progress.stop_reason(), None);

        reject_solution(&mut progress, "28", &remaining);
        assert_eq!(progress.stop_reason(), None);
        reject_solution(&mut progress, "29", &remaining);
        assert!(progress.stop_reason().unwrap().contains("submit_solution"));
    }

    #[test]
    fn returning_to_a_prior_solution_issue_count_does_not_reset_stagnation() {
        use DiagnosticCode::UnknownReadReceipt;

        let mut progress = RecoveryProgress::default();
        let first = [
            (UnknownReadReceipt, "solution.evidence[0].read_execution_id"),
            (UnknownReadReceipt, "solution.evidence[1].read_execution_id"),
        ];
        let reduced = [(UnknownReadReceipt, "solution.evidence[2].read_execution_id")];
        let reindexed = [(UnknownReadReceipt, "solution.evidence[3].read_execution_id")];
        reject_solution(&mut progress, "1", &first);
        reject_solution(&mut progress, "2", &reduced);
        reject_solution(&mut progress, "3", &first);
        reject_solution(&mut progress, "4", &reindexed);
        assert!(progress.stop_reason().unwrap().contains("submit_solution"));
    }

    #[test]
    fn verified_step_retires_search_without_spending_the_revision_opportunity() {
        let mut progress = RecoveryProgress::default();
        reject(&mut progress, "23", "search", "old.rs", false);
        progress.verified(Some("compile"), vec!["projection".into()]);
        assert_eq!(progress.active_batch(), None);
        reject(&mut progress, "29", "apply_patch", "smoke.rs", true);
        reject(&mut progress, "30", "submit_solution", "smoke.rs", true);
        assert_eq!(progress.active_batch(), Some("30"));
        assert_eq!(progress.failed_revisions, 1);
        assert!(progress.stop_reason().is_none());
    }

    #[test]
    fn different_write_tools_and_targets_share_the_stall_limit() {
        let mut progress = RecoveryProgress::default();
        reject(&mut progress, "1", "apply_patch", "a", false);
        reject(&mut progress, "2", "write_file", "b", true);
        reject(&mut progress, "3", "edit_file", "c", true);
        assert!(progress.stop_reason().unwrap().contains("source_write"));
    }

    #[test]
    fn undelivered_feedback_does_not_spend_retries() {
        let mut progress = RecoveryProgress::default();
        for _ in 0..8 {
            reject(&mut progress, "legacy", "read_file", "a", false);
        }
        progress.request_started(Some("another-batch".into()));
        assert!(progress.offered_batch.is_none());
        assert!(progress.stop_reason().is_none());
        reject(&mut progress, "offered-1", "read_file", "a", true);
        assert!(progress.stop_reason().is_none());
        reject(&mut progress, "offered-2", "read_file", "a", true);
        assert!(progress.stop_reason().is_some());
    }

    #[test]
    fn switching_obligations_and_accepting_revisions_cannot_renew_the_total() {
        let mut progress = RecoveryProgress::default();
        progress.verified(Some("compile"), vec!["projection".into()]);
        for (index, tool) in [
            "read_file",
            "search",
            "list_files",
            "verify",
            "apply_patch",
            "submit_solution",
            "run_command",
        ]
        .into_iter()
        .enumerate()
        {
            reject(&mut progress, &index.to_string(), tool, "file", true);
            progress.verified(Some("compile"), vec!["projection".into()]);
        }
        assert_eq!(progress.failed_revisions, 6);
        progress.succeeded(&ToolCall::ListFiles { path: None });
        assert!(
            progress
                .stop_reason()
                .unwrap()
                .contains("Six correction requests")
        );
        progress.verified(None, vec!["cli".into()]);
        assert!(progress.stop_reason().is_none());
    }
}
