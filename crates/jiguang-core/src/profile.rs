use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    model::{MessagesVendor, ModelBinding},
    tool_specs::{TOOLS, ToolSpec, create_file_tool},
};

/// The variants identify immutable presentation choices recorded in the run ledger.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileId {
    #[default]
    BaselineV1,
    BaselineV2,
    BaselineV3,
    #[serde(rename = "baseline-v4")]
    BaselineV4,
    Adaptive,
    #[serde(rename = "openai-responses-v1")]
    OpenAiResponsesV1,
    #[serde(rename = "openai-responses-v2")]
    OpenAiResponsesV2,
    #[serde(rename = "openai-responses-v3")]
    OpenAiResponsesV3,
    #[serde(rename = "openai-responses-v4")]
    OpenAiResponsesV4,
    #[serde(rename = "openai-responses-v5")]
    OpenAiResponsesV5,
    #[serde(rename = "openai-responses-v6")]
    OpenAiResponsesV6,
    #[serde(rename = "openai-responses-v7")]
    OpenAiResponsesV7,
    #[serde(rename = "openai-responses-v8")]
    OpenAiResponsesV8,
    #[serde(rename = "openai-responses-v9")]
    OpenAiResponsesV9,
    #[serde(rename = "deepseek-v4-pro-v1")]
    DeepSeekV4ProV1,
    #[serde(rename = "deepseek-v4-pro-v2")]
    DeepSeekV4ProV2,
    #[serde(rename = "deepseek-flash-messages-v1")]
    DeepSeekFlashMessagesV1,
    #[serde(rename = "deepseek-flash-messages-v2")]
    DeepSeekFlashMessagesV2,
    #[serde(rename = "deepseek-flash-messages-v3")]
    DeepSeekFlashMessagesV3,
    #[serde(rename = "deepseek-flash-messages-v4")]
    DeepSeekFlashMessagesV4,
    #[serde(rename = "deepseek-flash-messages-v5")]
    DeepSeekFlashMessagesV5,
    #[serde(rename = "deepseek-flash-messages-v7")]
    DeepSeekFlashMessagesV7,
    #[serde(rename = "deepseek-flash-messages-v8")]
    DeepSeekFlashMessagesV8,
    #[serde(rename = "deepseek-flash-messages-v9")]
    DeepSeekFlashMessagesV9,
    #[serde(rename = "deepseek-flash-messages-v10")]
    DeepSeekFlashMessagesV10,
    #[serde(rename = "deepseek-flash-messages-v11")]
    DeepSeekFlashMessagesV11,
    #[serde(rename = "deepseek-flash-messages-v12")]
    DeepSeekFlashMessagesV12,
    #[serde(rename = "deepseek-flash-messages-v13")]
    DeepSeekFlashMessagesV13,
    #[serde(rename = "deepseek-flash-messages-v14")]
    DeepSeekFlashMessagesV14,
    #[serde(rename = "deepseek-flash-messages-v15")]
    DeepSeekFlashMessagesV15,
    #[serde(rename = "deepseek-flash-messages-v16")]
    DeepSeekFlashMessagesV16,
    #[serde(rename = "deepseek-flash-messages-v17")]
    DeepSeekFlashMessagesV17,
    #[serde(rename = "deepseek-flash-messages-v18")]
    DeepSeekFlashMessagesV18,
    #[serde(rename = "deepseek-flash-messages-v19")]
    DeepSeekFlashMessagesV19,
}

impl ProfileId {
    pub(crate) fn uses_engineering_workflow(self) -> bool {
        matches!(
            self,
            Self::BaselineV2 | Self::BaselineV3 | Self::BaselineV4 | Self::Adaptive
        )
    }

    pub fn uses_solution(self) -> bool {
        matches!(self, Self::BaselineV4 | Self::Adaptive)
    }

    pub(crate) fn uses_change_plan(self) -> bool {
        matches!(self, Self::BaselineV3 | Self::BaselineV4)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BaselineV1 => "baseline-v1",
            Self::BaselineV2 => "baseline-v2",
            Self::BaselineV3 => "baseline-v3",
            Self::BaselineV4 => "baseline-v4",
            Self::Adaptive => "adaptive",
            Self::OpenAiResponsesV1 => "openai-responses-v1",
            Self::OpenAiResponsesV2 => "openai-responses-v2",
            Self::OpenAiResponsesV3 => "openai-responses-v3",
            Self::OpenAiResponsesV4 => "openai-responses-v4",
            Self::OpenAiResponsesV5 => "openai-responses-v5",
            Self::OpenAiResponsesV6 => "openai-responses-v6",
            Self::OpenAiResponsesV7 => "openai-responses-v7",
            Self::OpenAiResponsesV8 => "openai-responses-v8",
            Self::OpenAiResponsesV9 => "openai-responses-v9",
            Self::DeepSeekV4ProV1 => "deepseek-v4-pro-v1",
            Self::DeepSeekV4ProV2 => "deepseek-v4-pro-v2",
            Self::DeepSeekFlashMessagesV1 => "deepseek-flash-messages-v1",
            Self::DeepSeekFlashMessagesV2 => "deepseek-flash-messages-v2",
            Self::DeepSeekFlashMessagesV3 => "deepseek-flash-messages-v3",
            Self::DeepSeekFlashMessagesV4 => "deepseek-flash-messages-v4",
            Self::DeepSeekFlashMessagesV5 => "deepseek-flash-messages-v5",
            Self::DeepSeekFlashMessagesV7 => "deepseek-flash-messages-v7",
            Self::DeepSeekFlashMessagesV8 => "deepseek-flash-messages-v8",
            Self::DeepSeekFlashMessagesV9 => "deepseek-flash-messages-v9",
            Self::DeepSeekFlashMessagesV10 => "deepseek-flash-messages-v10",
            Self::DeepSeekFlashMessagesV11 => "deepseek-flash-messages-v11",
            Self::DeepSeekFlashMessagesV12 => "deepseek-flash-messages-v12",
            Self::DeepSeekFlashMessagesV13 => "deepseek-flash-messages-v13",
            Self::DeepSeekFlashMessagesV14 => "deepseek-flash-messages-v14",
            Self::DeepSeekFlashMessagesV15 => "deepseek-flash-messages-v15",
            Self::DeepSeekFlashMessagesV16 => "deepseek-flash-messages-v16",
            Self::DeepSeekFlashMessagesV17 => "deepseek-flash-messages-v17",
            Self::DeepSeekFlashMessagesV18 => "deepseek-flash-messages-v18",
            Self::DeepSeekFlashMessagesV19 => "deepseek-flash-messages-v19",
        }
    }

    pub fn supports(self, binding: &ModelBinding) -> bool {
        match self {
            Self::BaselineV1
            | Self::BaselineV2
            | Self::BaselineV3
            | Self::BaselineV4
            | Self::Adaptive => true,
            Self::OpenAiResponsesV1
            | Self::OpenAiResponsesV2
            | Self::OpenAiResponsesV3
            | Self::OpenAiResponsesV4
            | Self::OpenAiResponsesV5
            | Self::OpenAiResponsesV6
            | Self::OpenAiResponsesV7
            | Self::OpenAiResponsesV8
            | Self::OpenAiResponsesV9 => {
                matches!(binding, ModelBinding::Responses { .. })
            }
            Self::DeepSeekV4ProV1 => {
                matches!(binding,
                    ModelBinding::DeepSeek { model, .. }
                    | ModelBinding::Messages { vendor: MessagesVendor::DeepSeek, model, .. }
                    if model == "deepseek-v4-pro")
            }
            Self::DeepSeekV4ProV2 => matches!(binding,
                ModelBinding::Messages { vendor: MessagesVendor::DeepSeek, model, .. }
                if model == "deepseek-v4-pro"),
            Self::DeepSeekFlashMessagesV1
            | Self::DeepSeekFlashMessagesV2
            | Self::DeepSeekFlashMessagesV3
            | Self::DeepSeekFlashMessagesV4
            | Self::DeepSeekFlashMessagesV5
            | Self::DeepSeekFlashMessagesV7
            | Self::DeepSeekFlashMessagesV8
            | Self::DeepSeekFlashMessagesV9
            | Self::DeepSeekFlashMessagesV10
            | Self::DeepSeekFlashMessagesV11
            | Self::DeepSeekFlashMessagesV12
            | Self::DeepSeekFlashMessagesV13
            | Self::DeepSeekFlashMessagesV14
            | Self::DeepSeekFlashMessagesV15
            | Self::DeepSeekFlashMessagesV16
            | Self::DeepSeekFlashMessagesV17
            | Self::DeepSeekFlashMessagesV18
            | Self::DeepSeekFlashMessagesV19 => matches!(binding,
                ModelBinding::Messages { vendor: MessagesVendor::DeepSeek, model, .. }
                if model == "deepseek-flash"),
        }
    }

    pub(crate) fn regression_creation_ready(self, passing: impl Fn(&str) -> bool) -> bool {
        match self {
            Self::BaselineV1 | Self::OpenAiResponsesV9 => passing("behavior") && passing("quality"),
            Self::DeepSeekFlashMessagesV19 => passing("behavior"),
            _ => false,
        }
    }

    pub(crate) fn instructions(self) -> Option<&'static str> {
        match self {
            Self::BaselineV4 => Some(include_str!("context/solution_prompt.md").trim_end()),
            Self::BaselineV1 | Self::BaselineV2 | Self::BaselineV3 | Self::Adaptive => None,
            Self::OpenAiResponsesV1
            | Self::OpenAiResponsesV2
            | Self::OpenAiResponsesV3
            | Self::OpenAiResponsesV4
            | Self::OpenAiResponsesV5
            | Self::OpenAiResponsesV6
            | Self::OpenAiResponsesV7
            | Self::OpenAiResponsesV8
            | Self::OpenAiResponsesV9 => Some(concat!(
                "Run the registered verify check first when the task asks to reproduce a failure. ",
                "Use search with a literal symbol and path=null for the entire repository. Use list_files with path=null for the root. ",
                "Read short line ranges around the target. Use the retained source_view to avoid reading the same lines again. ",
                "Use edit_file with the current version_id and exact source text without line labels. ",
                "Once a target snippet is clear, make a focused edit and move on to the remaining change or registered verify check. ",
                "Use the task's changed paths and observed checks to continue after history is trimmed."
            )),
            Self::DeepSeekV4ProV1 => Some(concat!(
                "Use list_files {} to discover the repository and search {\"query\":\"name\"} to search its entire tree. ",
                "A path, when supplied, is a repository-relative child such as src. Omit it for the root. ",
                "Use the built-in tools for reading and discovery. Use verify with the configured criterion ID to reproduce and test behavior. ",
                "For an existing file, read it to get its SHA-256, then use apply_patch with the smallest unique exact snippet. ",
                "Use write_file for a new file. If a tool fails, use its output to correct the arguments before trying again."
            )),
            Self::DeepSeekV4ProV2 => Some(concat!(
                "Use list_files {} for root discovery and search with a literal symbol to locate definitions. ",
                "If the task names the source files, start with those files. Use line ranges of about 100 lines. ",
                "Once you have the relevant code and its SHA-256, edit a small part and run verify rather than scanning the rest of the repository. ",
                "Observed checks in the task context persist when older tool turns are trimmed. A nonzero exit on the baseline establishes reproduction. ",
                "Use the configured verify tool to run external acceptance checks. Its checker may live outside the workspace. ",
                "Use apply_patch with exact source text. For multiple edits to one file, read the new hash before each subsequent edit."
            )),
            Self::DeepSeekFlashMessagesV1 => Some(concat!(
                "For repository discovery, use list_files {}. Read the relevant paths with read_file. ",
                "When the task asks for an initial reproduction, call verify with the configured criterion ID before editing. ",
                "Copy each expected_sha256 exactly from read_file. After editing, call verify again."
            )),
            Self::DeepSeekFlashMessagesV2 => Some(concat!(
                "Use list_files {} for discovery and read_file with focused line ranges. ",
                "Use verify to run the registered check. A nonzero observed check on the baseline records reproduction. ",
                "Once the relevant snippets are visible, edit instead of rereading them. ",
                "Send non-overlapping changes to one file in a single apply_patch call using its same current SHA-256 for every edit. ",
                "Copy source text without the line-number prefixes. Use the returned sha256 for subsequent edits and verify the final state."
            )),
            Self::DeepSeekFlashMessagesV3 => Some(concat!(
                "Run verify first when asked to reproduce a failure. A nonzero observed check on the baseline records reproduction. ",
                "If the task names files, start with them. Search for relevant symbols, then read only the ranges you need. ",
                "For each existing file, use edit_file with its latest version_id from read_file, write_file, or edit_file. Group exact, non-overlapping replacements. ",
                "Omit line-number prefixes from old and new text. Edit each file once its target snippets are visible, then move to the next file. ",
                "Use verify for the configured behavior checks, including an external verifier. Read artifacts only if the inline command output is incomplete."
            )),
            Self::DeepSeekFlashMessagesV8
            | Self::DeepSeekFlashMessagesV9
            | Self::DeepSeekFlashMessagesV10
            | Self::DeepSeekFlashMessagesV11
            | Self::DeepSeekFlashMessagesV12
            | Self::DeepSeekFlashMessagesV13
            | Self::DeepSeekFlashMessagesV14
            | Self::DeepSeekFlashMessagesV15
            | Self::DeepSeekFlashMessagesV16
            | Self::DeepSeekFlashMessagesV17
            | Self::DeepSeekFlashMessagesV18
            | Self::DeepSeekFlashMessagesV19 => Some(concat!(
                "Reproduce first with verify if requested. Work on one requirement at a time. ",
                "Start at named files or search for one relevant symbol, then read the needed function or about 60 lines. ",
                "Use exact source and version_id from the latest tool result or source_view. ",
                "Once you have enough evidence for an edit, make it and proceed to the next requirement. ",
                "For a failed check, inspect the captured output only as needed to get a concrete diagnostic. ",
                "Run a registered regression for edited code when its files are ready, then verify all remaining checks on the final workspace."
            )),
            Self::DeepSeekFlashMessagesV4
            | Self::DeepSeekFlashMessagesV5
            | Self::DeepSeekFlashMessagesV7 => Some(concat!(
                "Run verify first if the task requests a reproduction. Work through the required files one at a time. ",
                "Use the latest read_file result and the source_view near the end of the prompt for exact source already inspected. ",
                "Earlier lines kept in source_view complement the newest tool results. ",
                "Search by symbol to locate unknown code. Read the small missing range that you need next. ",
                "As soon as you see a unique target fragment, use edit_file with the path's version_id. Group independent replacements in that file. ",
                "Use exact old and new text without line labels. After editing, use verify for the configured checks."
            )),
        }
    }

    pub(crate) fn invalid_output_hint(self) -> &'static str {
        match self {
            Self::BaselineV1 => "",
            Self::BaselineV2 | Self::BaselineV3 | Self::BaselineV4 | Self::Adaptive => {
                " Use the current tool schema and provide all required fields."
            }
            Self::OpenAiResponsesV1
            | Self::OpenAiResponsesV2
            | Self::OpenAiResponsesV3
            | Self::OpenAiResponsesV4
            | Self::OpenAiResponsesV5
            | Self::OpenAiResponsesV6
            | Self::OpenAiResponsesV7
            | Self::OpenAiResponsesV8
            | Self::OpenAiResponsesV9 => {
                " Issue one focused tool call using the schema. Pass null for a root search or listing path."
            }
            Self::DeepSeekV4ProV1
            | Self::DeepSeekV4ProV2
            | Self::DeepSeekFlashMessagesV1
            | Self::DeepSeekFlashMessagesV2
            | Self::DeepSeekFlashMessagesV3
            | Self::DeepSeekFlashMessagesV4
            | Self::DeepSeekFlashMessagesV5
            | Self::DeepSeekFlashMessagesV7
            | Self::DeepSeekFlashMessagesV8
            | Self::DeepSeekFlashMessagesV9
            | Self::DeepSeekFlashMessagesV10
            | Self::DeepSeekFlashMessagesV11
            | Self::DeepSeekFlashMessagesV12
            | Self::DeepSeekFlashMessagesV13
            | Self::DeepSeekFlashMessagesV14
            | Self::DeepSeekFlashMessagesV15
            | Self::DeepSeekFlashMessagesV16
            | Self::DeepSeekFlashMessagesV17
            | Self::DeepSeekFlashMessagesV18
            | Self::DeepSeekFlashMessagesV19 => {
                " Re-read the tool schema. For root discovery, call list_files with {}."
            }
        }
    }

    pub(crate) fn replay_preview_limit(self, newer_calls: usize) -> Option<usize> {
        if self.uses_version_id() {
            return Some(match newer_calls {
                0..=2 => 4608,
                3..=6 => 1024,
                _ => 384,
            });
        }
        matches!(self, Self::DeepSeekV4ProV2 | Self::DeepSeekFlashMessagesV2)
            .then_some(if newer_calls < 4 { 6144 } else { 1024 })
    }

    pub(crate) fn uses_version_id(self) -> bool {
        matches!(
            self,
            Self::OpenAiResponsesV1
                | Self::OpenAiResponsesV2
                | Self::OpenAiResponsesV3
                | Self::OpenAiResponsesV4
                | Self::OpenAiResponsesV5
                | Self::OpenAiResponsesV6
                | Self::OpenAiResponsesV7
                | Self::OpenAiResponsesV8
                | Self::OpenAiResponsesV9
                | Self::DeepSeekFlashMessagesV3
                | Self::DeepSeekFlashMessagesV4
                | Self::DeepSeekFlashMessagesV5
                | Self::DeepSeekFlashMessagesV7
                | Self::DeepSeekFlashMessagesV8
                | Self::DeepSeekFlashMessagesV9
                | Self::DeepSeekFlashMessagesV10
                | Self::DeepSeekFlashMessagesV11
                | Self::DeepSeekFlashMessagesV12
                | Self::DeepSeekFlashMessagesV13
                | Self::DeepSeekFlashMessagesV14
                | Self::DeepSeekFlashMessagesV15
                | Self::DeepSeekFlashMessagesV16
                | Self::DeepSeekFlashMessagesV17
                | Self::DeepSeekFlashMessagesV18
                | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn uses_source_view(self) -> bool {
        matches!(
            self,
            Self::OpenAiResponsesV1
                | Self::OpenAiResponsesV2
                | Self::OpenAiResponsesV3
                | Self::OpenAiResponsesV4
                | Self::OpenAiResponsesV5
                | Self::OpenAiResponsesV6
                | Self::OpenAiResponsesV7
                | Self::OpenAiResponsesV8
                | Self::OpenAiResponsesV9
                | Self::DeepSeekFlashMessagesV4
                | Self::DeepSeekFlashMessagesV5
                | Self::DeepSeekFlashMessagesV7
                | Self::DeepSeekFlashMessagesV8
                | Self::DeepSeekFlashMessagesV9
                | Self::DeepSeekFlashMessagesV10
                | Self::DeepSeekFlashMessagesV11
                | Self::DeepSeekFlashMessagesV12
                | Self::DeepSeekFlashMessagesV13
                | Self::DeepSeekFlashMessagesV14
                | Self::DeepSeekFlashMessagesV15
                | Self::DeepSeekFlashMessagesV16
                | Self::DeepSeekFlashMessagesV17
                | Self::DeepSeekFlashMessagesV18
                | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn compacts_discovery(self) -> bool {
        matches!(
            self,
            Self::OpenAiResponsesV1
                | Self::OpenAiResponsesV2
                | Self::OpenAiResponsesV3
                | Self::OpenAiResponsesV4
                | Self::OpenAiResponsesV5
                | Self::OpenAiResponsesV6
                | Self::OpenAiResponsesV7
                | Self::OpenAiResponsesV8
                | Self::OpenAiResponsesV9
                | Self::DeepSeekFlashMessagesV5
                | Self::DeepSeekFlashMessagesV7
                | Self::DeepSeekFlashMessagesV8
                | Self::DeepSeekFlashMessagesV9
                | Self::DeepSeekFlashMessagesV10
                | Self::DeepSeekFlashMessagesV11
                | Self::DeepSeekFlashMessagesV12
                | Self::DeepSeekFlashMessagesV13
                | Self::DeepSeekFlashMessagesV14
                | Self::DeepSeekFlashMessagesV15
                | Self::DeepSeekFlashMessagesV16
                | Self::DeepSeekFlashMessagesV17
                | Self::DeepSeekFlashMessagesV18
                | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn uses_flash_recovery(self) -> bool {
        matches!(
            self,
            Self::DeepSeekFlashMessagesV7
                | Self::DeepSeekFlashMessagesV8
                | Self::DeepSeekFlashMessagesV9
                | Self::DeepSeekFlashMessagesV10
                | Self::DeepSeekFlashMessagesV11
                | Self::DeepSeekFlashMessagesV12
                | Self::DeepSeekFlashMessagesV13
                | Self::DeepSeekFlashMessagesV14
                | Self::DeepSeekFlashMessagesV15
                | Self::DeepSeekFlashMessagesV16
                | Self::DeepSeekFlashMessagesV17
                | Self::DeepSeekFlashMessagesV18
                | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn focuses_flash_discovery(self) -> bool {
        matches!(
            self,
            Self::DeepSeekFlashMessagesV8
                | Self::DeepSeekFlashMessagesV9
                | Self::DeepSeekFlashMessagesV10
                | Self::DeepSeekFlashMessagesV11
                | Self::DeepSeekFlashMessagesV12
                | Self::DeepSeekFlashMessagesV13
                | Self::DeepSeekFlashMessagesV14
                | Self::DeepSeekFlashMessagesV15
                | Self::DeepSeekFlashMessagesV16
                | Self::DeepSeekFlashMessagesV17
                | Self::DeepSeekFlashMessagesV18
                | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn projects_flash_context(self) -> bool {
        matches!(
            self,
            Self::DeepSeekFlashMessagesV9
                | Self::DeepSeekFlashMessagesV10
                | Self::DeepSeekFlashMessagesV11
                | Self::DeepSeekFlashMessagesV12
                | Self::DeepSeekFlashMessagesV13
                | Self::DeepSeekFlashMessagesV14
                | Self::DeepSeekFlashMessagesV15
                | Self::DeepSeekFlashMessagesV16
                | Self::DeepSeekFlashMessagesV17
                | Self::DeepSeekFlashMessagesV18
                | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn shows_check_history(self) -> bool {
        matches!(self, Self::DeepSeekV4ProV2 | Self::DeepSeekFlashMessagesV2)
            || self.uses_version_id()
    }

    pub(crate) fn preserves_responses_task_history(self) -> bool {
        matches!(
            self,
            Self::OpenAiResponsesV2
                | Self::OpenAiResponsesV3
                | Self::OpenAiResponsesV4
                | Self::OpenAiResponsesV5
                | Self::OpenAiResponsesV6
                | Self::OpenAiResponsesV7
                | Self::OpenAiResponsesV8
                | Self::OpenAiResponsesV9
        )
    }

    pub(crate) fn uses_cli_contract(self) -> bool {
        self == Self::OpenAiResponsesV9 || self.stages_cli_dependency()
    }

    pub(crate) fn stages_cli_dependency(self) -> bool {
        matches!(self, Self::BaselineV1 | Self::DeepSeekFlashMessagesV19)
    }

    pub(crate) fn uses_diagnostic_prewrite(self) -> bool {
        matches!(
            self,
            Self::BaselineV1 | Self::OpenAiResponsesV9 | Self::DeepSeekFlashMessagesV19
        )
    }

    pub(crate) fn place_user_input(self, input: &str) -> (&str, &str) {
        if self.preserves_responses_task_history() {
            ("", input)
        } else {
            (input, "")
        }
    }

    pub(crate) fn runtime_tools(
        self,
        commands_granted: bool,
        preserves_request_prefix: bool,
    ) -> Vec<ToolSpec> {
        let mut tools = self.tools(commands_granted);
        if self == Self::BaselineV1 && !preserves_request_prefix {
            // Established signed histories require their original schema.
            tools.insert(0, self.list_files_tool());
            tools.retain(|tool| tool.name != "run_command" || commands_granted);
            if let Some(command) = tools.iter_mut().find(|tool| tool.name == "run_command") {
                command.description = "Run only an exact authorized argv. Use list_files, search, or read_file for discovery and verify for registered checks.";
            }
        }
        tools
    }

    pub(crate) fn tools(self, commands_granted: bool) -> Vec<ToolSpec> {
        let mut tools = TOOLS.clone();
        if self == Self::BaselineV1 {
            return tools;
        }
        tools.retain(|tool| tool.name != "run_command" || commands_granted);
        if self.uses_engineering_workflow() {
            tools.retain(|tool| tool.name != "write_file");
            tools.insert(0, self.list_files_tool());
            tools.push(create_file_tool());
            if self == Self::BaselineV3 {
                if let Some(read) = tools.iter_mut().find(|tool| tool.name == "read_file") {
                    read.description = "Read UTF-8 and SHA-256. Use a 1-based inclusive range of at most 500 lines. Prefer the current plan's short missing range.";
                }
                tools.push(crate::tool_specs::plan_change_tool());
            }
            if self.uses_solution() {
                tools.push(if self == Self::Adaptive {
                    crate::solution::adaptive_spec()
                } else {
                    crate::solution::spec()
                });
            }
            return tools;
        }
        if self.uses_version_id() {
            tools.retain(|tool| tool.name != "apply_patch");
            tools.push(crate::tool_specs::versioned_edit_tool());
        }
        for tool in &mut tools {
            match tool.name {
                "search" if !self.uses_strict_paths() => {
                    tool.description = "Search a literal in source files. Example for the whole workspace: {\"query\":\"retries\"}. Omit path for the root.";
                    tool.parameters["required"] = json!(["query"]);
                }
                "apply_patch" if self != Self::DeepSeekFlashMessagesV2 => {
                    tool.description = "Edit existing files using one small, unique, exact replacement per file. Read each file first and copy its current SHA-256 as expected_sha256."
                }
                "write_file" if self.uses_version_id() => {
                    tool.description = "Create a new UTF-8 file with expected_sha256=null. On success, use the returned version_id for follow-up replacements with edit_file.";
                }
                "write_file" => {
                    tool.description = "Create a new UTF-8 file with expected_sha256=null. For a small change in an existing file, use apply_patch."
                }
                "verify" => {
                    tool.description = "Run the registered behavior check by accepting its criterion ID. Use this for reproduction and final verification."
                }
                "read_file" if self == Self::DeepSeekV4ProV2 => {
                    tool.description = "Read the exact source with its SHA-256. Use 1-based start_line and end_line to read the relevant function or a range of about 100 lines."
                }
                "read_file" if self.uses_source_view() => {
                    tool.description = "Read focused lines of a file and get its version_id. See source_view for complete lines already inspected. Prefer a short missing range around the target.";
                }
                "read_file" if self.uses_version_id() => {
                    tool.description = "Read exact UTF-8 source and get the version_id for edit_file. Select a focused inclusive line range, usually 40–80 lines. Use null for a default bound.";
                }
                _ => {}
            }
        }
        tools.insert(0, self.list_files_tool());
        tools
    }

    pub(crate) fn list_files_tool(self) -> ToolSpec {
        let mut tool = ToolSpec {
            name: "list_files",
            description: "List Git workspace paths without a shell. Use {} at the workspace root, or {\"path\":\"src\"} to inspect a subdirectory.",
            parameters: json!({"type":"object", "properties":{
                "path":{"type":["string","null"],"description":"Relative child directory. Omit for workspace root."}
            }, "additionalProperties":false}),
        };
        if self.uses_strict_paths() {
            tool.description = "List Git workspace paths without a shell. Set path to null for the root or a relative subdirectory such as src.";
            tool.parameters["required"] = json!(["path"]);
            tool.parameters["properties"]["path"]["description"] =
                json!("Relative child directory, or null for the workspace root.");
        }
        tool
    }

    fn uses_strict_paths(self) -> bool {
        matches!(
            self,
            Self::OpenAiResponsesV1
                | Self::OpenAiResponsesV2
                | Self::OpenAiResponsesV3
                | Self::OpenAiResponsesV4
                | Self::OpenAiResponsesV5
                | Self::OpenAiResponsesV6
                | Self::OpenAiResponsesV7
                | Self::OpenAiResponsesV8
                | Self::OpenAiResponsesV9
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_context_profile_preserves_strict_nullable_paths() {
        let profile = ProfileId::OpenAiResponsesV1;
        assert!(profile.uses_source_view() && profile.shows_check_history());
        let tools = profile.tools(false);
        assert_eq!(
            serde_json::to_value(&tools).unwrap(),
            serde_json::to_value(ProfileId::OpenAiResponsesV2.tools(false)).unwrap()
        );
        assert!(tools.iter().any(|tool| tool.name == "edit_file"));
        assert!(!tools.iter().any(|tool| tool.name == "run_command"));
        for tool in &tools {
            let properties = tool.parameters["properties"].as_object().unwrap();
            let required = tool.parameters["required"].as_array().unwrap();
            assert_eq!(required.len(), properties.len(), "{}", tool.name);
            assert!(
                properties
                    .keys()
                    .all(|name| required.contains(&json!(name)))
            );
        }
        for name in ["search", "list_files"] {
            let tool = tools.iter().find(|tool| tool.name == name).unwrap();
            assert_eq!(
                tool.parameters["properties"]["path"]["type"],
                json!(["string", "null"])
            );
        }
    }

    #[test]
    fn version_one_keeps_edit_preconditions_and_restores_command_presentation_for_grants() {
        let tuned = ProfileId::DeepSeekV4ProV1;
        let no_grant = tuned.tools(false);
        let granted = tuned.tools(true);
        assert!(!no_grant.iter().any(|tool| tool.name == "run_command"));
        assert_eq!(granted.len(), no_grant.len() + 1);
        let edit = no_grant
            .iter()
            .find(|tool| tool.name == "apply_patch")
            .unwrap();
        let required = edit.parameters["properties"]["edits"]["items"]["required"]
            .as_array()
            .unwrap();
        assert!(required.contains(&json!("expected_sha256")));
        assert!(
            !ProfileId::BaselineV1
                .tools(false)
                .iter()
                .any(|tool| tool.name == "list_files")
        );
    }

    #[test]
    fn baseline_exposes_discovery_without_changing_signed_tool_definitions() {
        let profile = ProfileId::BaselineV1;
        let tools = profile.runtime_tools(false, false);
        assert!(tools.iter().any(|tool| tool.name == "list_files"));
        assert!(!tools.iter().any(|tool| tool.name == "run_command"));
        assert!(profile.runtime_tools(true, false).iter().any(|tool| {
            tool.name == "run_command" && tool.description.contains("exact authorized argv")
        }));
        assert_eq!(
            serde_json::to_value(profile.runtime_tools(false, true)).unwrap(),
            serde_json::to_value(profile.tools(false)).unwrap(),
        );
    }
}
