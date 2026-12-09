use crate::{
    context::{ModelRequest, PromptItem},
    model::{ModelReply, ModelTurn, ToolRequest},
    ports::ToolCall,
    tool_specs::ToolSpec,
    tool_validation::{DiagnosticCode, RejectedToolBatch, ToolDiagnostic},
};

pub(super) fn action_names(catalog: &[ToolSpec], allows_calls: bool) -> Vec<&'static str> {
    if !allows_calls {
        return Vec::new();
    }
    catalog.iter().map(|tool| tool.name).collect()
}

/// Retain the historical profile's guidance and tool selection.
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
    action_names(request.tools, request.allow_tools)
}

pub(super) fn reject_unavailable(reply: &mut ModelReply, advertised: &[&str]) -> bool {
    let Some(calls) = reply.turn.tool_requests() else {
        return false;
    };
    let failures = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| !is_advertised(call, advertised));
    let mut batch = None::<RejectedToolBatch>;
    for (index, unavailable) in failures {
        let message = if matches!(unavailable.call, ToolCall::RunCommand { .. }) {
            "run_command is unavailable for this request. Use list_files, search or read_file for discovery and verify for registered checks."
        } else if matches!(unavailable.call, ToolCall::Verify { .. }) {
            "verify is unavailable for this request. Follow the current instructions for registered checks."
        } else {
            "This tool is unavailable for this request. Use create_file for new files or apply_patch on current source when allowed."
        };
        batch
            .get_or_insert_with(|| RejectedToolBatch::from_requests(calls))
            .reject(
                index,
                ToolDiagnostic::new(DiagnosticCode::UnavailableTool, "", message),
            );
    }
    if let Some(mut batch) = batch {
        batch.native_replay = false;
        reply.turn = ModelTurn::RejectedTools { batch };
        return true;
    }
    false
}

fn is_advertised(request: &ToolRequest, advertised: &[&str]) -> bool {
    // Check the executable action as well as its provider-facing name.
    let name = request.call.wire_name();
    advertised.contains(&name)
        && request
            .provider_call
            .as_ref()
            .is_none_or(|provider| provider.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::ProviderCall, tool_specs::CREATE_FILE_TOOL};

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
            assert_eq!(!reject_unavailable(&mut reply, &advertised), valid);
        }
    }

    #[test]
    fn verification_outside_the_review_allow_list_is_rejected_before_execution() {
        let mut reply = ModelReply {
            turn: ModelTurn::tool(ToolCall::Verify {
                criterion_id: "behavior".into(),
            }),
            usage: None,
            assistant_replay: None,
        };
        assert!(reject_unavailable(
            &mut reply,
            &["read_file", "apply_patch"]
        ));
        let ModelTurn::RejectedTools { batch } = reply.turn else {
            panic!("Expected a rejected tool batch.");
        };
        let receipt = serde_json::to_string(&batch).unwrap();
        assert!(receipt.contains("verify is unavailable for this request"));
        assert!(!batch.native_replay);
    }
}
