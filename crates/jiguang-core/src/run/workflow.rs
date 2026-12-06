use crate::{
    context::{ModelRequest, PromptItem},
    model::{ModelError, ModelErrorKind, ModelReply, ToolRequest},
    ports::ToolCall,
    tool_specs::{CREATE_FILE_TOOL, EDIT_LINE_RANGES_TOOL, EDIT_LINES_TOOL, PLAN_CHANGE_TOOL},
};

/// Bind guidance and runtime validation to the actual, budgeted request.
pub(super) fn assemble_tools(request: &mut ModelRequest<'_>) -> Vec<&'static str> {
    if !request.allow_tools {
        return Vec::new();
    }
    let prefix = request
        .items
        .iter()
        .take_while(|item| {
            matches!(
                item,
                PromptItem::Instructions(_) | PromptItem::StableInstructions(_)
            )
        })
        .count();
    request.items.splice(
        prefix..prefix,
        request
            .tools
            .iter()
            .filter_map(|tool| tool.workflow_guidance().map(PromptItem::StableInstructions)),
    );
    request.tools.iter().map(|tool| tool.name).collect()
}

pub(super) fn validate_tools(
    reply: &mut ModelReply,
    advertised: &[&str],
) -> Result<(), ModelError> {
    let Some(calls) = reply.turn.tool_requests_mut() else {
        return Ok(());
    };
    let Some(unavailable) = calls.iter().find(|call| !is_advertised(call, advertised)) else {
        return Ok(());
    };
    let message = if matches!(unavailable.call, ToolCall::RunCommand { .. }) {
        "run_command is unavailable for this request. Use list_files, search or read_file for discovery and verify for registered checks."
    } else {
        "A requested tool is unavailable for this request. Choose from the current tool definitions. Use create_file for new files or apply_patch on current source for existing files when offered."
    };
    Err(ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message: message.into(),
        usage: reply.usage,
        retry_after_ms: None,
    })
}

fn is_advertised(request: &ToolRequest, advertised: &[&str]) -> bool {
    // Check the executable action as well as its provider-facing name.
    let name = match &request.call {
        ToolCall::ReadFile { .. } => "read_file",
        ToolCall::ReadArtifact { .. } => "read_artifact",
        ToolCall::Search { .. } => "search",
        ToolCall::ListFiles { .. } => "list_files",
        ToolCall::ApplyPatch { .. } => "apply_patch",
        ToolCall::EditFile { .. } => "edit_file",
        ToolCall::EditLines { .. } => EDIT_LINES_TOOL,
        ToolCall::EditLineRanges { .. } => EDIT_LINE_RANGES_TOOL,
        ToolCall::WriteFile {
            expected_sha256: None,
            ..
        } => CREATE_FILE_TOOL,
        ToolCall::WriteFile { .. } => "write_file",
        ToolCall::RunCommand { .. } => "run_command",
        ToolCall::Verify { .. } => "verify",
        ToolCall::PlanChange { .. } => PLAN_CHANGE_TOOL,
        ToolCall::SubmitSolution { .. } => "submit_solution",
        ToolCall::VerifyCommand { .. } => return false,
    };
    advertised.contains(&name)
        && request
            .provider_call
            .as_ref()
            .is_none_or(|provider| provider.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelTurn, ProviderCall};

    #[test]
    fn create_file_alias_cannot_hide_an_overwrite_or_an_unavailable_command() {
        let advertised = [CREATE_FILE_TOOL, "verify"];
        let write = |expected_sha256| {
            ModelTurn::tool(ToolCall::WriteFile {
                path: "fixture.rs".into(),
                contents: "contents".into(),
                expected_sha256,
            })
        };
        let forged = ModelTurn::Tool(ToolRequest {
            call: ToolCall::RunCommand {
                argv: vec!["ls".into()],
            },
            provider_call: Some(ProviderCall {
                call_id: "fixture".into(),
                name: "verify".into(),
                arguments: "{}".into(),
            }),
        });
        for (turn, valid) in [
            (write(None), true),
            (write(Some("null".into())), false),
            (forged, false),
        ] {
            let mut reply = ModelReply {
                turn,
                usage: None,
                assistant_replay: None,
            };
            assert_eq!(validate_tools(&mut reply, &advertised).is_ok(), valid);
        }
    }
}
