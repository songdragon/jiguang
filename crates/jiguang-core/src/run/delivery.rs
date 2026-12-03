use std::{collections::BTreeSet, path::Path};

use crate::{
    event::Ledger,
    model::{MAX_TOOL_BATCH, ToolRequest},
    ports::ToolCall,
};

pub(crate) struct DeliveryBudget<'a> {
    pending_paths: BTreeSet<&'a Path>,
    remaining_tools: u64,
    reserved: u64,
}

impl<'a> DeliveryBudget<'a> {
    pub(super) fn plan(
        ledger: &'a Ledger,
        missing: &[String],
        remaining_tools: u64,
    ) -> Option<Self> {
        if missing.is_empty() || remaining_tools == 0 {
            return None;
        }
        let criteria = &ledger.task.acceptance_criteria;
        if !criteria.iter().any(|check| check.after_write.is_some()) {
            return None;
        }
        let pending_paths: BTreeSet<_> = criteria
            .iter()
            .filter(|check| missing.contains(&check.id))
            .filter_map(|check| check.after_write.as_deref())
            .map(Path::new)
            .filter(|path| !super::early_checks::wrote_path(ledger.revision_history(), path))
            .collect();
        let reserved = missing.len() as u64 + pending_paths.len() as u64;
        Some(Self {
            pending_paths,
            remaining_tools,
            reserved,
        })
    }

    pub(crate) fn guidance(&self, remaining_tokens: u64) -> String {
        let missing_deliverables = if self.pending_paths.is_empty() {
            String::new()
        } else {
            format!(
                "No confirmed write for the registered trigger files {:?}. If these files need changes, implement the focused regression with its production change. ",
                self.pending_paths
            )
        };
        format!(
            "This run has {} tool calls and {remaining_tokens} tokens left. Reserve {} tool calls for pending file writes and registered checks. {missing_deliverables}Use the narrowest necessary discovery. Limit each discovery-only batch to {}. Finish after missing checks pass on the final workspace.",
            self.remaining_tools,
            self.reserved,
            self.discovery_batch_limit()
        )
    }

    pub(crate) fn has_pending_write(&self) -> bool {
        !self.pending_paths.is_empty()
    }

    pub(crate) fn pending_paths(&self) -> &BTreeSet<&Path> {
        &self.pending_paths
    }

    pub(crate) fn pending_test_directory(&self) -> Option<&Path> {
        if self.pending_paths.len() != 1 {
            return None;
        }
        self.pending_paths.first()?.parent()
    }

    pub(super) fn validate_batch(&self, calls: &[ToolRequest]) -> Result<(), &'static str> {
        if calls.len() as u64 > self.discovery_batch_limit()
            && calls.iter().all(|request| is_discovery(&request.call))
        {
            return Err(
                "This discovery-only batch consumes tool slots reserved for delivery. Request one specific read, or continue with an edit or registered verify.",
            );
        }
        Ok(())
    }

    fn discovery_batch_limit(&self) -> u64 {
        // Keep one targeted read available even inside the delivery reserve.
        self.remaining_tools
            .saturating_sub(self.reserved)
            .clamp(1, MAX_TOOL_BATCH as u64)
    }
}

fn is_discovery(call: &ToolCall) -> bool {
    matches!(
        call,
        ToolCall::ReadFile { .. }
            | ToolCall::Search { .. }
            | ToolCall::ListFiles { .. }
            | ToolCall::ReadArtifact { .. }
    )
}
