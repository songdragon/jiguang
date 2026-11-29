use serde::{Serialize, Serializer, ser::SerializeSeq};
use serde_json::json;

use crate::{
    ports::{Snapshot, ToolCall, ToolExchange},
    task::Task,
};

#[derive(Serialize)]
pub struct Context<'a> {
    pub task: &'a Task,
    pub project_instructions: Option<&'a str>,
    pub baseline: &'a Snapshot,
    pub workspace: &'a Snapshot,
    pub changed_paths: &'a [String],
    pub missing_criteria: &'a [String],
    pub granted_commands: &'a [Vec<String>],
    pub user_input: &'a str,
    pub feedback: &'a str,
    pub omitted_tool_exchanges: usize,
    #[serde(serialize_with = "serialize_history")]
    pub history: &'a [ToolExchange],
}

impl Context<'_> {
    pub(crate) fn shorten(&mut self) -> bool {
        if self.history.len() <= 1 {
            return false;
        }
        let count = self.history.len() / 2;
        self.history = &self.history[count..];
        self.omitted_tool_exchanges += count;
        true
    }
}

fn serialize_history<S: Serializer>(
    history: &[ToolExchange],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut items = serializer.serialize_seq(Some(history.len()))?;
    for exchange in history {
        let intent = &exchange.intent;
        let call = match &intent.call {
            ToolCall::WriteFile { path, .. } => json!({"tool": "write_file", "path": path}),
            ToolCall::ApplyPatch { edits } => {
                let paths: Vec<_> = edits.iter().map(|edit| &edit.path).collect();
                json!({"tool": "apply_patch", "paths": paths})
            }
            call => serde_json::to_value(call).map_err(serde::ser::Error::custom)?,
        };
        items.serialize_element(
            &json!({"call": call, "effect": intent.effect, "result": exchange.result}),
        )?;
    }
    items.end()
}
