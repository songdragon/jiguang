use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{model::CallReplay, task::AcceptanceCriterion};

/// Maximum number of inclusive lines in a source or artifact read.
pub const MAX_READ_LINES: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolCall {
    ReadFile {
        path: String,
        start_line: Option<usize>,
        end_line: Option<usize>,
    },
    ReadArtifact {
        id: String,
        start_line: Option<usize>,
        end_line: Option<usize>,
    },
    SearchMemory {
        query: String,
    },
    ReadMemory {
        id: String,
        start_line: Option<usize>,
        end_line: Option<usize>,
    },
    Search {
        query: String,
        path: Option<String>,
    },
    ListFiles {
        path: Option<String>,
    },
    ApplyPatch {
        edits: Vec<FileEdit>,
    },
    EditFile {
        path: String,
        #[serde(alias = "read_id")]
        version_id: usize,
        edits: Vec<TextReplacement>,
    },
    /// Temporary proposal resolved against a focused read before execution.
    EditLines {
        version_id: usize,
        start_line: usize,
        end_line: usize,
        new: String,
    },
    /// Temporary proposal resolved as one replacement against a focused read.
    EditLineRanges {
        version_id: usize,
        edits: Vec<LineReplacement>,
    },
    WriteFile {
        path: String,
        contents: String,
        expected_sha256: Option<String>,
    },
    RunCommand {
        argv: Vec<String>,
    },
    PlanChange {
        plan: Box<ChangePlan>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        solution_step: Option<crate::solution::StepBinding>,
    },
    Verify {
        criterion_id: String,
    },
    SubmitSolution {
        solution: Box<crate::solution::Solution>,
    },
    /// Historical placeholder for a call that failed before it was admitted.
    RejectedCall {
        name: String,
        arguments: String,
    },
    /// Local-only command verification. The executor checks the existing exact grant.
    VerifyCommand {
        argv: Vec<String>,
    },
}

impl ToolCall {
    pub(crate) fn wire_name(&self) -> &str {
        match self {
            Self::ReadFile { .. } => "read_file",
            Self::ReadArtifact { .. } => "read_artifact",
            Self::SearchMemory { .. } => "search_memory",
            Self::ReadMemory { .. } => "read_memory",
            Self::Search { .. } => "search",
            Self::ListFiles { .. } => "list_files",
            Self::ApplyPatch { .. } => "apply_patch",
            Self::EditFile { .. } => "edit_file",
            Self::EditLines { .. } => "edit_lines",
            Self::EditLineRanges { .. } => "edit_line_ranges",
            Self::WriteFile {
                expected_sha256: None,
                ..
            } => "create_file",
            Self::WriteFile { .. } => "write_file",
            Self::RunCommand { .. } => "run_command",
            Self::PlanChange { .. } => "plan_change",
            Self::Verify { .. } => "verify",
            Self::SubmitSolution { .. } => "submit_solution",
            Self::RejectedCall { .. } => "rejected_call",
            Self::VerifyCommand { .. } => "verify_command",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangePlan {
    pub behavior: String,
    pub entrypoint: String,
    pub paths: Vec<String>,
    pub criterion_id: String,
    pub evidence: Vec<SourceAnchor>,
    pub gap: Option<SourceGap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceAnchor {
    pub path: String,
    pub sha256: String,
    pub symbol: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceGap {
    pub path: String,
    pub question: String,
    pub symbol: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextReplacement {
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineReplacement {
    pub start_line: usize,
    pub end_line: usize,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEdit {
    pub path: String,
    pub expected_sha256: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub bytes: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub fingerprint: String,
    pub head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub before: Option<String>,
    pub after: String,
    #[serde(default)]
    pub preserve_displaced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    ReadOnly,
    Files(Vec<FileChange>),
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    pub status: ToolStatus,
    pub output: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<crate::tool_validation::ToolDiagnostic>,
    pub artifacts: Vec<Artifact>,
    pub verification: Option<Box<Snapshot>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_evidence: Option<Box<VerificationEvidence>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_read_sha256: Option<Box<FileReadDigest>>,
    /// Coverage and continuation of the original source or artifact read preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_read_page: Option<Box<FileReadPage>>,
    /// Confirmed subset of a file intent whose recovery found other edits unapplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_file_edits: Option<Box<RecoveredFileEdits>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecoveredFileEdits(Box<[FileChange]>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileReadDigest(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadPage {
    pub first_line: usize,
    pub last_complete_line: Option<usize>,
    pub next_start_line: Option<usize>,
    /// The preview contains only a prefix of this line. Starting again at it
    /// with the same byte limit would not reveal any new text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oversized_line: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationEvidence {
    pub task_revision: u64,
    pub criterion_id: String,
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub before: Snapshot,
    pub after: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_input: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_tests_executed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cargo_test: Option<CargoTestEvidence>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
}

impl VerificationEvidence {
    pub(crate) fn has_isolated_input(&self) -> bool {
        !self.legacy && self.isolated_input.as_ref() == Some(&self.before)
    }

    pub(crate) fn matches_check(&self, check: &AcceptanceCriterion, revision: u64) -> bool {
        self.task_revision == revision && self.criterion_id == check.id && self.argv == check.argv
    }

    pub(crate) fn proves_named_test(&self, check: &AcceptanceCriterion) -> bool {
        check.cargo_test_name().is_none_or(|name| {
            !self.legacy
                && self
                    .cargo_test
                    .as_ref()
                    .is_some_and(|test| test.name == name && test.status == CargoTestStatus::Passed)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoTestEvidence {
    pub name: String,
    pub status: CargoTestStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CargoTestStatus {
    Passed,
    NotPassed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Ok,
    Error,
    NeedsApproval,
    Conflict,
    Uncertain,
    Skipped,
}

impl ToolResult {
    pub fn recovered_file_edits(&self) -> Option<&[FileChange]> {
        self.recovered_file_edits
            .as_ref()
            .map(|edits| edits.0.as_ref())
    }

    pub fn record_recovered_file_edits(&mut self, edits: impl IntoIterator<Item = FileChange>) {
        self.recovered_file_edits = Some(Box::new(RecoveredFileEdits(edits.into_iter().collect())));
    }

    pub fn new(status: ToolStatus, output: impl Into<String>) -> Self {
        Self {
            status,
            output: output.into(),
            diagnostics: Vec::new(),
            artifacts: Vec::new(),
            verification: None,
            verification_evidence: None,
            file_read_sha256: None,
            file_read_page: None,
            recovered_file_edits: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolIntent {
    pub execution_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    pub call: ToolCall,
    pub effect: Effect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<CallReplay>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTool {
    pub execution_id: String,
    pub call: ToolCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<CallReplay>,
}

impl PlannedTool {
    pub(crate) fn into_intent(self, batch_id: String, effect: Effect) -> ToolIntent {
        ToolIntent {
            execution_id: self.execution_id,
            batch_id: Some(batch_id),
            call: self.call,
            effect,
            replay: self.replay,
        }
    }

    pub(crate) fn matches(&self, intent: &ToolIntent) -> bool {
        self.execution_id == intent.execution_id
            && self.call == intent.call
            && self.replay == intent.replay
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExchange {
    pub intent: ToolIntent,
    pub result: ToolResult,
}

impl ToolExchange {
    pub(crate) fn file_version(&self) -> Option<(&str, &str)> {
        if self.result.status == ToolStatus::Ok
            && let ToolCall::ReadFile { path, .. } = &self.intent.call
        {
            return self
                .result
                .file_read_sha256
                .as_ref()
                .map(|digest| (path.as_str(), digest.0.as_str()));
        }
        let change = self.confirmed_single_file_edit()?;
        Some((&change.path, &change.after))
    }

    pub(crate) fn failed_verification(
        &self,
        check: &AcceptanceCriterion,
        revision: u64,
    ) -> Option<&VerificationEvidence> {
        let proof = self.result.verification_evidence.as_deref()?;
        (self.result.status == ToolStatus::Error
            && self.intent.effect == Effect::Command
            && matches!(&self.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
            && !proof.legacy
            && proof.matches_check(check, revision)
            && proof.exit_code.is_some_and(|code| {
                code != 0 || (proof.no_tests_executed && check.after_write.is_some())
            })
            && proof.after.as_ref() == Some(&proof.before))
            .then_some(proof)
    }

    pub(crate) fn may_change_workspace(&self) -> bool {
        self.invalidates_file_versions()
            || (self.result.status != ToolStatus::Skipped
                && matches!(&self.intent.effect, Effect::Files(changes) if changes.iter()
                    .any(|change| change.before.as_deref() != Some(change.after.as_str()))))
    }

    pub(crate) fn invalidates_file_versions(&self) -> bool {
        self.result.status == ToolStatus::Uncertain
            || (self.intent.effect == Effect::Command
                && self.result.status != ToolStatus::Skipped
                && self
                    .result
                    .verification_evidence
                    .as_ref()
                    .is_none_or(|proof| proof.after.as_ref() != Some(&proof.before)))
    }

    pub(crate) fn confirmed_file_edits(&self) -> &[FileChange] {
        if matches!(
            self.intent.call,
            ToolCall::EditFile { .. } | ToolCall::WriteFile { .. } | ToolCall::ApplyPatch { .. }
        ) && let Effect::Files(changes) = &self.intent.effect
        {
            match self.result.status {
                ToolStatus::Ok => changes,
                ToolStatus::Error => self.result.recovered_file_edits().unwrap_or_default(),
                _ => &[],
            }
        } else {
            &[]
        }
    }

    pub(crate) fn confirmed_single_file_edit(&self) -> Option<&FileChange> {
        match self.confirmed_file_edits() {
            [change] if change.before.as_deref() != Some(change.after.as_str()) => Some(change),
            _ => None,
        }
    }
}

#[allow(async_fn_in_trait)]
pub trait ToolExecutor {
    fn load_task_document(
        &self,
        _reference: &crate::memory::DocumentReference,
        _work: &WorkControl,
    ) -> Result<String, String> {
        Err("The tool executor does not provide registered task documents.".into())
    }

    fn publish_task_memory(&self, _view: &crate::memory::TaskMemory<'_>) -> Result<(), String> {
        Ok(())
    }

    fn project_instructions(&self, _work: &WorkControl) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Returns true only when the executor has confirmed the path does not exist.
    fn file_is_missing(&self, _path: &std::path::Path, _work: &WorkControl) -> bool {
        false
    }

    /// Confirm that a settled read still describes the current workspace source.
    fn source_matches(
        &self,
        _path: &std::path::Path,
        _sha256: &str,
        _work: &WorkControl,
    ) -> Result<bool, String> {
        Err("The tool executor cannot verify a current source digest.".into())
    }

    async fn changes(&mut self, work: &WorkControl) -> Result<Option<Artifact>, String>;
    /// Read the current working-tree diff for an explicitly requested contract review.
    async fn review_changes(&mut self, _work: &WorkControl) -> Result<String, String> {
        Err("The workspace executor does not provide a diff for contract review.".into())
    }
    async fn snapshot(&mut self, work: &WorkControl) -> Result<Snapshot, String>;
    fn prepare(&mut self, call: &ToolCall, work: &WorkControl) -> Result<Effect, ToolResult>;
    async fn execute(&mut self, intent: &ToolIntent, work: &WorkControl) -> ToolResult;
    fn reconcile(&mut self, intent: &ToolIntent) -> ToolResult;
}

/// A shared stop condition usable from both asynchronous and blocking work.
#[derive(Clone, Default)]
pub struct WorkControl {
    pub cancel: CancellationToken,
    pub deadline: Option<Instant>,
}

#[derive(Clone, Copy)]
pub enum WorkStop {
    Cancelled,
    Deadline,
}

impl WorkStop {
    pub fn message(self) -> &'static str {
        match self {
            Self::Cancelled => "Run cancelled.",
            Self::Deadline => "Run time budget exhausted.",
        }
    }
}

impl WorkControl {
    pub fn stopped(&self) -> Option<WorkStop> {
        if self.cancel.is_cancelled() {
            Some(WorkStop::Cancelled)
        } else if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            Some(WorkStop::Deadline)
        } else {
            None
        }
    }

    pub fn check(&self) -> Result<(), &'static str> {
        self.stopped().map_or(Ok(()), |stop| Err(stop.message()))
    }
}
