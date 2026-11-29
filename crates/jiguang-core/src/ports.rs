use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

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
    Search {
        query: String,
        path: Option<String>,
    },
    ApplyPatch {
        edits: Vec<FileEdit>,
    },
    WriteFile {
        path: String,
        contents: String,
        expected_sha256: Option<String>,
    },
    RunCommand {
        argv: Vec<String>,
    },
    Verify {
        criterion_id: String,
    },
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
    pub artifacts: Vec<Artifact>,
    pub verification: Option<Snapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Ok,
    Error,
    NeedsApproval,
    Conflict,
    Uncertain,
}

impl ToolResult {
    pub fn new(status: ToolStatus, output: impl Into<String>) -> Self {
        Self {
            status,
            output: output.into(),
            artifacts: Vec::new(),
            verification: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolIntent {
    pub execution_id: String,
    pub call: ToolCall,
    pub effect: Effect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExchange {
    pub intent: ToolIntent,
    pub result: ToolResult,
}

#[allow(async_fn_in_trait)]
pub trait ToolExecutor {
    fn project_instructions(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn changes(&mut self) -> Result<Option<Artifact>, String>;
    fn snapshot(&mut self) -> Result<Snapshot, String>;
    fn prepare(&mut self, call: &ToolCall) -> Result<Effect, ToolResult>;
    async fn execute(&mut self, intent: &ToolIntent, cancel: &CancellationToken) -> ToolResult;
    fn reconcile(&mut self, intent: &ToolIntent) -> ToolResult;
}
