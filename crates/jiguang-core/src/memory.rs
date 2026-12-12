//! Versioned task documents and rebuildable views of committed task facts.
use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

use serde::{Deserialize, Serialize};

use crate::ports::Snapshot;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentInput {
    pub id: String,
    pub path: String,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub heading: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub step: Option<String>,
}

impl DocumentInput {
    pub fn validate(&self) -> Result<(), String> {
        let path = Path::new(&self.path);
        if path.extension().is_none_or(|ext| ext != "md")
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
        {
            return Err(format!(
                "Memory document {:?} needs a workspace-relative Markdown path.",
                self.id
            ));
        }
        if self.id.is_empty()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || self.title.trim().is_empty()
            || self.summary.trim().is_empty()
            || self
                .step
                .as_ref()
                .is_some_and(|step| !self.required || step.trim().is_empty())
        {
            return Err(format!(
                "Invalid memory document metadata for {:?}. A step needs required=true.",
                self.id
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentReference {
    pub document: DocumentInput,
    pub sha256: String,
    pub first_line: usize,
    pub last_line: usize,
}

impl DocumentReference {
    pub(crate) fn validate_all(references: &[Self]) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for reference in references {
            reference.document.validate()?;
            if !ids.insert(&reference.document.id) {
                return Err(format!(
                    "Duplicate memory document ID {:?}.",
                    reference.document.id
                ));
            }
            if !valid_digest(&reference.sha256)
                || reference.first_line == 0
                || reference.last_line < reference.first_line
            {
                return Err(format!(
                    "Invalid pinned range or digest for {:?}.",
                    reference.document.id
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn required_at(&self, step: Option<&str>) -> bool {
        self.document.required
            && self
                .document
                .step
                .as_deref()
                .is_none_or(|id| Some(id) == step)
    }
}

pub fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentedSource {
    pub path: String,
    pub sha256: String,
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryEvidence {
    pub execution_id: String,
    pub tool: String,
    pub path: Option<String>,
    pub sha256: Option<String>,
    pub lines: Option<(usize, usize)>,
    pub artifact_ids: Vec<String>,
    pub check_id: Option<String>,
    pub check_snapshot: Option<Snapshot>,
    pub status: crate::ports::ToolStatus,
}

#[derive(Debug, Serialize)]
pub struct TaskMemory<'a> {
    pub task_id: &'a str,
    pub revision: u64,
    pub cursor: u64,
    pub goal: &'a str,
    pub active_step: Option<&'a str>,
    pub finished_steps: Vec<String>,
    pub next_action: Option<String>,
    pub workspace: Option<&'a Snapshot>,
    pub changed_paths: &'a [String],
    pub pending_checks: &'a [String],
    pub latest_failure: Option<String>,
    pub outcome: Option<crate::run::RunOutcome>,
    pub documents: &'a [DocumentReference],
    pub evidence: Vec<MemoryEvidence>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_references_round_trip_and_reject_duplicates() {
        let reference = DocumentReference {
            document: DocumentInput {
                id: "design".into(),
                path: "docs/design.md".into(),
                title: "Design".into(),
                summary: "Protocol".into(),
                heading: Some("Request".into()),
                required: true,
                step: Some("cli".into()),
            },
            sha256: "a".repeat(64),
            first_line: 2,
            last_line: 10,
        };
        let decoded: DocumentReference =
            serde_json::from_slice(&serde_json::to_vec(&reference).unwrap()).unwrap();
        assert_eq!(decoded, reference);
        assert!(decoded.required_at(Some("cli")));
        assert!(!decoded.required_at(None));
        assert!(DocumentReference::validate_all(std::slice::from_ref(&decoded)).is_ok());
        assert!(DocumentReference::validate_all(&[decoded, reference]).is_err());
    }
}
