use std::{collections::BTreeSet, path::Path};

use crate::{
    context::{SourceCoverage, hidden_read_range, unseen_read_range},
    event::Ledger,
    model::{MAX_TOOL_BATCH, ModelReply, ToolRequest},
    ports::ToolCall,
    tool_specs::{CREATE_FILE_TOOL, ToolSpec},
};

const FIRST_ACTION_READ_LINES: usize = 96;

#[derive(Clone, Copy)]
pub(crate) enum FirstAction {
    InspectOrEdit,
    InspectNamed,
    InspectUnseen,
    InspectVisible,
    Edit,
}

pub(super) struct SelectedAction {
    pub(super) index: usize,
    pub(super) replacement: Option<ToolCall>,
    pub(super) restores_source: bool,
}

impl SelectedAction {
    fn unchanged(index: usize) -> Self {
        Self {
            index,
            replacement: None,
            restores_source: false,
        }
    }
}

impl FirstAction {
    pub(super) fn tools(
        self,
        tools: &[ToolSpec],
        scoped_delivery: Option<&DeliveryBudget<'_>>,
    ) -> Vec<ToolSpec> {
        tools
            .iter()
            .filter(|tool| {
                matches!(tool.name, "edit_file" | "write_file" | "request_input")
                    || (!matches!(self, Self::Edit) && tool.name == "read_file")
            })
            .cloned()
            .map(|mut tool| {
                if let Some(plan) = scoped_delivery && tool.name == "write_file" {
                    tool.description = "Create the registered regression with complete contents. For a production change to an existing file use edit_file.";
                    tool.parameters["properties"]["path"]["enum"] =
                        serde_json::json!(plan.pending_paths());
                }
                tool
            })
            .collect()
    }

    pub(crate) fn guidance(self) -> &'static str {
        match self {
            Self::InspectOrEdit => {
                "Take one action. Use edit_file on the exact source and version_id, or create the new registered file. If a specific detail is missing, you can first read one range of at most 96 lines."
            }
            Self::InspectNamed => {
                "Choose one required change and edit it using exact source. If its source is missing, read at most 96 lines from an explicitly named file. At most two targeted reads are available."
            }
            Self::InspectUnseen => {
                "Implement one required change using exact observed source and its version_id. If the next edit is missing source, request a range from the one named file you intend to edit. The runtime reads a bounded portion containing new lines."
            }
            Self::InspectVisible => {
                "Make one required edit in the current source focus using exact text and version_id. Read a named file only for a needed range the current source view does not show."
            }
            Self::Edit => {
                "The targeted read is complete. Use one edit_file call with exact observed source and version_id, or create the new registered file. Continue the other requirements after this change."
            }
        }
    }

    pub(super) fn select(
        self,
        calls: &[ToolRequest],
        delivery: Option<&DeliveryBudget<'_>>,
        ledger: &Ledger,
        visible: &SourceCoverage,
        restored: &SourceCoverage,
    ) -> Result<SelectedAction, &'static str> {
        if matches!(
            self,
            Self::InspectNamed | Self::InspectUnseen | Self::InspectVisible
        ) && let Some(index) = calls
            .iter()
            .position(|request| matches!(request.call, ToolCall::EditFile { .. }))
        {
            return Ok(SelectedAction::unchanged(index));
        }
        for (index, request) in calls.iter().enumerate() {
            if matches!(self, Self::InspectUnseen | Self::InspectVisible)
                && matches!(request.call, ToolCall::ReadFile { .. })
            {
                if let Some((call, restores_source)) = selected_read(
                    &request.call,
                    ledger,
                    matches!(self, Self::InspectVisible),
                    visible,
                    restored,
                ) {
                    return Ok(SelectedAction {
                        index,
                        replacement: (call != request.call).then_some(call),
                        restores_source,
                    });
                }
            } else if self.permits(&request.call, delivery, ledger) {
                return Ok(SelectedAction::unchanged(index));
            }
        }
        Err(self.guidance())
    }

    fn permits(
        self,
        call: &ToolCall,
        delivery: Option<&DeliveryBudget<'_>>,
        ledger: &Ledger,
    ) -> bool {
        match call {
            ToolCall::EditFile { .. } => true,
            ToolCall::WriteFile {
                path,
                expected_sha256: None,
                ..
            } => delivery.is_some_and(|plan| plan.pending_paths().contains(Path::new(path))),
            ToolCall::ReadFile {
                start_line: Some(start),
                end_line: Some(end),
                path,
            } => {
                !matches!(self, Self::Edit)
                    && (!matches!(self, Self::InspectNamed)
                        || (ledger.task.names_path(Path::new(path))
                            && !ledger.run_history().iter().any(|entry| {
                                entry.intent.call == *call
                                    && entry.result.status == crate::ports::ToolStatus::Ok
                            })))
                    && *start > 0
                    && end
                        .checked_sub(*start)
                        .is_some_and(|distance| distance < FIRST_ACTION_READ_LINES)
            }
            _ => false,
        }
    }
}

fn selected_read(
    call: &ToolCall,
    ledger: &Ledger,
    allow_restore: bool,
    visible: &SourceCoverage,
    restored: &SourceCoverage,
) -> Option<(ToolCall, bool)> {
    let ToolCall::ReadFile {
        path,
        start_line: Some(start),
        end_line: Some(end),
    } = call
    else {
        return None;
    };
    if !ledger.task.names_path(Path::new(path)) {
        return None;
    }
    let history = ledger.current_revision_source();
    let ((start, end), restores_source) = if let Some(range) =
        unseen_read_range(history, path, *start, *end, FIRST_ACTION_READ_LINES)
    {
        (range, false)
    } else if allow_restore {
        (
            hidden_read_range(
                history,
                visible,
                restored,
                path,
                *start,
                *end,
                FIRST_ACTION_READ_LINES,
            )?,
            true,
        )
    } else {
        return None;
    };
    Some((
        ToolCall::ReadFile {
            path: path.clone(),
            start_line: Some(start),
            end_line: Some(end),
        },
        restores_source,
    ))
}

pub(crate) struct DeliveryBudget<'a> {
    pending_paths: BTreeSet<&'a Path>,
    remaining_tools: u64,
    reserved: u64,
    pending_file_missing: bool,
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
            pending_file_missing: false,
        })
    }

    pub(super) fn observe_pending_file(&mut self, is_missing: impl FnOnce(&Path) -> bool) {
        self.pending_file_missing = self.pending_path().is_some_and(is_missing);
    }

    pub(crate) fn pending_file_missing(&self) -> bool {
        self.pending_file_missing
    }

    pub(super) fn can_recheck_before_write(&self) -> bool {
        self.pending_file_missing && self.remaining_tools > self.reserved
    }

    pub(crate) fn guidance(
        &self,
        remaining_tokens: u64,
        pending_creation: Option<&Path>,
    ) -> String {
        let missing_deliverables = if let Some(path) = pending_creation {
            format!(
                "The registered file {} is absent. Create it with complete contents when ready. ",
                path.display()
            )
        } else if self.pending_paths.is_empty() {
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

    pub(crate) fn first_edit_guidance(&self, remaining_tokens: u64) -> String {
        format!(
            "{} tools and {remaining_tokens} tokens remain. Reserve {} tools for pending writes and checks. Make a required implementation change. Create only a registered regression file.",
            self.remaining_tools, self.reserved,
        )
    }

    pub(super) fn can_inspect_before_edit(&self) -> bool {
        self.can_use_discovery_slots_before_edit(1)
    }

    pub(super) fn can_use_discovery_slots_before_edit(&self, slots: u64) -> bool {
        self.remaining_tools > self.reserved.saturating_add(slots)
    }

    pub(crate) fn has_pending_write(&self) -> bool {
        !self.pending_paths.is_empty()
    }

    pub(crate) fn pending_paths(&self) -> &BTreeSet<&Path> {
        &self.pending_paths
    }

    pub(crate) fn pending_test_directory(&self) -> Option<&Path> {
        self.pending_path()?.parent()
    }

    pub(super) fn pending_path(&self) -> Option<&Path> {
        (self.pending_paths.len() == 1)
            .then(|| self.pending_paths.first().copied())
            .flatten()
    }

    pub(super) fn compact_tools(&self, tools: &[ToolSpec]) -> Option<Vec<ToolSpec>> {
        let path = self.pending_path()?;
        if self.pending_file_missing {
            return Some(vec![ToolSpec {
                name: CREATE_FILE_TOOL,
                description: "Create the registered file with its complete UTF-8 contents.",
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "enum": [path]},
                        "contents": {"type": "string"},
                    },
                    "required": ["path", "contents"],
                    "additionalProperties": false,
                }),
            }]);
        }
        Some(
            tools
                .iter()
                .filter(|tool| matches!(tool.name, "read_file" | "write_file" | "edit_file"))
                .cloned()
                .map(|mut tool| {
                    tool.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
                    tool
                })
                .collect(),
        )
    }

    pub(super) fn validate_compact_batch(&self, calls: &[ToolRequest]) -> Result<(), &'static str> {
        if self.pending_file_missing {
            return match calls {
                [request]
                    if matches!(&request.call,
                    ToolCall::WriteFile { path, expected_sha256: None, contents }
                    if Some(Path::new(path)) == self.pending_path()
                        && !rust_regression_placeholder(Path::new(path), contents)) =>
                {
                    Ok(())
                }
                _ => Err(
                    "Use create_file with the exact registered path and a complete, runnable test.",
                ),
            };
        }
        let path = match calls {
            [request] => match &request.call {
                ToolCall::ReadFile { path, .. }
                | ToolCall::WriteFile { path, .. }
                | ToolCall::EditFile { path, .. } => Some(Path::new(path)),
                _ => None,
            },
            _ => None,
        };
        if path.is_some() && path == self.pending_path() {
            Ok(())
        } else {
            Err("Use one read or write action on the indicated regression file.")
        }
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

fn rust_regression_placeholder(path: &Path, contents: &str) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
        && contents
            .trim()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(super) fn is_discovery(call: &ToolCall) -> bool {
    matches!(
        call,
        ToolCall::ReadFile { .. }
            | ToolCall::Search { .. }
            | ToolCall::ListFiles { .. }
            | ToolCall::ReadArtifact { .. }
    )
}

pub(super) fn omit_pending_read(reply: &mut ModelReply, pending: &Path) -> Result<(), String> {
    let Some(original) = reply.turn.tool_requests_mut() else {
        return Ok(());
    };
    let mut known_absent = true;
    let kept: Vec<_> = original
        .iter()
        .filter(|request| match &request.call {
            ToolCall::ReadFile { path, .. } if Path::new(path) == pending => !known_absent,
            ToolCall::WriteFile { path, .. } if Path::new(path) == pending => {
                known_absent = false;
                true
            }
            ToolCall::RunCommand { .. } | ToolCall::Verify { .. } => {
                known_absent = false;
                true
            }
            _ => true,
        })
        .cloned()
        .collect();
    if kept.len() == original.len() {
        return Ok(());
    }
    if kept.is_empty() {
        return Err(format!(
            "The registered file {} is absent. Supply a creation with complete contents when ready, or work on the existing implementation.",
            pending.display()
        ));
    }
    super::replace_tool_batch(reply, kept);
    Ok(())
}

pub(super) fn omit_visible_reads(
    reply: &mut ModelReply,
    visible: &SourceCoverage,
) -> Result<(), String> {
    let Some(original) = reply.turn.tool_requests_mut() else {
        return Ok(());
    };
    // A read following a command or edit in the proposed batch may observe a new version.
    if original
        .iter()
        .any(|request| !matches!(request.call, ToolCall::ReadFile { .. }))
    {
        return Ok(());
    }
    let kept: Vec<_> = original
        .iter()
        .filter(|request| match &request.call {
            ToolCall::ReadFile {
                path,
                start_line: Some(start),
                end_line: Some(end),
            } if *start > 0 && end >= start => !visible.contains_range(path, *start, *end),
            _ => true,
        })
        .cloned()
        .collect();
    if kept.len() == original.len() {
        return Ok(());
    }
    if kept.is_empty() {
        return Err("The requested ranges are already visible in the current source view. Use the shown version to edit, or read the specific range still missing.".into());
    }
    super::replace_tool_batch(reply, kept);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelTurn;

    #[test]
    fn compact_rust_delivery_rejects_bare_identifiers_before_writing() {
        let path = Path::new("tests/regression.rs");
        let budget = DeliveryBudget {
            pending_paths: [path].into(),
            remaining_tools: 7,
            reserved: 6,
            pending_file_missing: true,
        };
        let validate = |contents: &str| {
            budget.validate_compact_batch(&[ToolRequest {
                call: ToolCall::WriteFile {
                    path: path.to_string_lossy().into_owned(),
                    expected_sha256: None,
                    contents: contents.into(),
                },
                provider_call: None,
            }])
        };
        assert!(validate("placeholder").is_err());
        assert!(validate(" \n ").is_err());
        assert!(validate("#[test]\nfn exercises_the_fix() { assert!(observed()); }").is_ok());
        assert!(!rust_regression_placeholder(
            Path::new("inputs.txt"),
            "word"
        ));
    }

    #[test]
    fn visible_read_filter_keeps_missing_ranges_and_after_write_reads() {
        let mut visible = SourceCoverage::default();
        visible.record("lib.rs", "10 | fn ready() {\n11 | }\n");
        let read = |end_line| ToolRequest {
            call: ToolCall::ReadFile {
                path: "lib.rs".into(),
                start_line: Some(10),
                end_line: Some(end_line),
            },
            provider_call: None,
        };
        let mut reply = ModelReply {
            turn: ModelTurn::ToolBatch {
                calls: vec![read(11), read(14)],
            },
            usage: None,
            assistant_replay: None,
        };
        omit_visible_reads(&mut reply, &visible).unwrap();
        assert_eq!(
            reply.turn,
            ModelTurn::ToolBatch {
                calls: vec![read(14)]
            }
        );
        reply.turn = ModelTurn::Tool(read(11));
        assert!(omit_visible_reads(&mut reply, &visible).is_err());

        let write = ToolRequest {
            call: ToolCall::WriteFile {
                path: "lib.rs".into(),
                contents: "fn next() {}".into(),
                expected_sha256: Some("a".into()),
            },
            provider_call: None,
        };
        let after_write = ModelTurn::ToolBatch {
            calls: vec![write, read(11)],
        };
        reply.turn = after_write.clone();
        omit_visible_reads(&mut reply, &visible).unwrap();
        assert_eq!(reply.turn, after_write);
    }

    #[test]
    fn absent_read_is_omitted_until_the_batch_can_create_the_file() {
        let pending = "tests/regression.rs";
        let read = ToolRequest {
            call: ToolCall::ReadFile {
                path: pending.into(),
                start_line: Some(1),
                end_line: Some(20),
            },
            provider_call: None,
        };
        let create = ToolRequest {
            call: ToolCall::WriteFile {
                path: pending.into(),
                contents: "fn regression() {}".into(),
                expected_sha256: None,
            },
            provider_call: None,
        };
        let mut reply = ModelReply {
            turn: ModelTurn::ToolBatch {
                calls: vec![read.clone(), create.clone(), read.clone()],
            },
            usage: None,
            assistant_replay: None,
        };
        omit_pending_read(&mut reply, Path::new(pending)).unwrap();
        assert_eq!(
            reply.turn,
            ModelTurn::ToolBatch {
                calls: vec![create, read.clone()]
            }
        );
        reply.turn = ModelTurn::Tool(read);
        assert!(
            omit_pending_read(&mut reply, Path::new(pending))
                .unwrap_err()
                .contains(pending)
        );
    }
}
