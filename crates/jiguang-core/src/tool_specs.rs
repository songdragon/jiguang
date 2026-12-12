use std::sync::LazyLock;

use serde::Serialize;
use serde_json::{Value, json};

pub const PLAN_CHANGE_TOOL: &str = "plan_change";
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
            "submit_solution" => Some(
                "Cite read receipts and submit one complete solution before cross-file changes. The runner selects each change; edit only its active paths.",
            ),
            PLAN_CHANGE_TOOL => Some(
                "Use plan_change to bind one behavior to current source, a connected entry point, and a registered check before a multi-file or stalled edit.",
            ),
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

pub(crate) fn plan_change_tool() -> ToolSpec {
    ToolSpec {
        name: PLAN_CHANGE_TOOL,
        description: "Select one verifiable change. Use exact source anchors and one registered criterion. A gap is one missing source range and question. Submit the plan first in a batch. With no gap, the same batch may edit its declared paths.",
        parameters: json!({
            "type":"object", "additionalProperties":false, "required":["plan"],
            "properties":{"plan":{
                "type":"object", "additionalProperties":false,
                "required":["behavior","entrypoint","paths","criterion_id","evidence","gap"],
                "properties":{
                    "behavior":{"type":"string"},
                    "entrypoint":{"type":"string","description":"Existing source file connecting this change."},
                    "paths":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":6},
                    "criterion_id":{"type":"string"},
                    "evidence":{"type":"array","minItems":1,"maxItems":6,"items":{
                        "type":"object","additionalProperties":false,"required":["path","sha256","symbol"],
                        "properties":{"path":{"type":"string"},"sha256":{"type":"string"},"symbol":{"type":"string"}}
                    }},
                    "gap":{"type":["object","null"],"additionalProperties":false,
                        "required":["path","question","symbol","start_line","end_line"],
                        "properties":{"path":{"type":"string"},"question":{"type":"string"},"symbol":{"type":"string"},
                            "start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}}}
                }
            }}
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

pub(crate) static MEMORY_TOOLS: LazyLock<Vec<ToolSpec>> = LazyLock::new(|| {
    vec![
        ToolSpec {
            name: "search_memory",
            description: "Search registered task documents and receipts by title, path, symbol or keyword.",
            parameters: json!({"type":"object","additionalProperties":false,"properties":{"query":{"type":"string","minLength":1}},"required":["query"]}),
        },
        ToolSpec {
            name: "read_memory",
            description: "Read a registered, pinned task document by ID. Line numbers are absolute in the registered version. Null starts or ends at its registered bounds.",
            parameters: json!({"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"start_line":{"type":["integer","null"],"minimum":1},"end_line":{"type":["integer","null"],"minimum":1}},"required":["id","start_line","end_line"]}),
        },
    ]
});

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
        ("apply_patch", "Replace unique, non-overlapping source fragments. Use the same current read_file SHA-256 per file. Only a zero-byte file accepts one insertion with old=\"\".", json!({"edits": {"type": "array", "items": edit}})),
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
