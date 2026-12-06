use std::sync::LazyLock;

use serde::Serialize;
use serde_json::{Value, json};

pub const CREATE_FILE_TOOL: &str = "create_file";
pub const EDIT_LINES_TOOL: &str = "edit_lines";
pub const EDIT_LINE_RANGES_TOOL: &str = "edit_line_ranges";
pub(crate) const MAX_EDIT_REPLACEMENTS: usize = 32;

#[derive(Clone, Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

impl ToolSpec {
    pub(crate) fn workflow_guidance(&self) -> Option<&'static str> {
        match self.name {
            "apply_patch" => Some("Use apply_patch for a focused change in an existing file."),
            CREATE_FILE_TOOL => Some("Use create_file when a required file is absent."),
            "verify" => Some(
                "Use verify with a registered criterion ID. Its result supplies acceptance evidence.",
            ),
            "run_command" => Some(
                "Use run_command when the task needs an exact authorized command outside the registered checks.",
            ),
            _ => None,
        }
    }
}

pub(crate) fn create_file_tool() -> ToolSpec {
    ToolSpec {
        name: CREATE_FILE_TOOL,
        description: "Create an absent UTF-8 file at a workspace-relative path. An existing file is rejected.",
        parameters: json!({
            "type": "object", "additionalProperties": false,
            "properties": {"path": {"type": "string"}, "contents": {"type": "string"}},
            "required": ["path", "contents"]
        }),
    }
}

pub(crate) fn versioned_edit_tool() -> ToolSpec {
    ToolSpec {
        name: "edit_file",
        description: "Edit one existing file using its version_id from a successful read_file, write_file, or edit_file of that path. Send unique, exact, non-overlapping old/new text replacements together.",
        parameters: json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "path": {"type": "string"},
                "version_id": {"type": "integer", "minimum": 1},
                "edits": {"type": "array", "minItems": 1, "maxItems": MAX_EDIT_REPLACEMENTS, "items": {
                    "type": "object", "additionalProperties": false,
                    "properties": {"old": {"type": "string"}, "new": {"type": "string"}},
                    "required": ["old", "new"]
                }}
            },
            "required": ["path", "version_id", "edits"]
        }),
    }
}

pub(crate) static TOOLS: LazyLock<Vec<ToolSpec>> = LazyLock::new(|| {
    let string = json!({"type": "string"});
    let nullable_string = json!({"type": ["string", "null"]});
    let line = json!({"type": ["integer", "null"], "minimum": 1});
    let argv = json!({"type": "array", "items": string, "minItems": 1});
    let edit = json!({
        "type": "object", "additionalProperties": false,
        "properties": {"path": string, "expected_sha256": string, "old": string, "new": string},
        "required": ["path", "expected_sha256", "old", "new"]
    });
    [
        ("read_file", "Read a UTF-8 file with its SHA-256. Lines are 1-based and inclusive. Use null for defaults.", json!({"path": string, "start_line": line, "end_line": line})),
        ("read_artifact", "Read captured logs by artifact ID and 1-based inclusive line range. Use null for defaults.", json!({"id": string, "start_line": line, "end_line": line})),
        ("search", "Search tracked and non-ignored files for a single literal. Set path to null to search the full workspace.", json!({"query": string, "path": nullable_string})),
        ("apply_patch", "Replace unique, non-overlapping source fragments. All edits to a file must use the same current SHA-256 from read_file.", json!({"edits": {"type": "array", "items": edit}})),
        ("write_file", "Write a complete UTF-8 file. Use expected_sha256=null for new files and the last read hash for existing files.", json!({"path": string, "contents": string, "expected_sha256": nullable_string})),
        ("run_command", "Run an exact authorized argv in the workspace root. Use verify for configured acceptance checks.", json!({"argv": argv})),
        ("verify", "Run the trusted command registered for an acceptance criterion.", json!({"criterion_id": string})),
        ("request_input", "Ask for input when progress requires clarification or a user decision.", json!({"message": string})),
    ]
    .into_iter()
    .map(|(name, description, properties)| {
        let required: Vec<_> = properties.as_object().expect("schema properties").keys().collect();
        ToolSpec {
            name,
            description,
            parameters: json!({"type": "object", "properties": properties,
                "required": required, "additionalProperties": false}),
        }
    })
    .collect()
});
