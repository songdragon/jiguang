//! Offline request encoder for the JG-0226 cache probes.
use std::io::{self, Read};

use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{MessagesThinking, MessagesVendor, ModelAdapter},
    model_policy::{BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, OPENAI_ENDPOINT},
    tool_specs::ToolSpec,
};
use jiguang_platform::providers::{messages::Messages, responses::Responses};
use serde_json::{Value, json};

fn encode(adapter: &impl ModelAdapter, args: &Value) -> Result<Value, String> {
    if let Some(body) = args.get("body") {
        let bytes = serde_json::to_vec(body).map_err(|error| error.to_string())?;
        return Ok(json!({
            "prefixes": adapter.cache_prefix_fingerprints(&bytes),
            "estimate": adapter.estimate_window_input(&bytes),
        }));
    }
    let system = args["system"]
        .as_str()
        .ok_or("Missing system instructions")?;
    let prompt = args["prompt"].as_str().ok_or("Missing user prompt")?;
    let tools = [ToolSpec {
        name: "read_cache_fixture",
        description: "Read the one synthetic cache-acceptance fixture and return its stamp.",
        parameters: json!({
            "type": "object",
            "properties": {"artifact": {"type": "string", "enum": ["cache-fixture"]}},
            "required": ["artifact"],
            "additionalProperties": false,
        }),
    }];
    let bytes = adapter
        .prepare(&ModelRequest {
            items: vec![
                PromptItem::StableInstructions(system),
                PromptItem::Feedback(prompt.into()),
            ],
            tools: &tools,
            max_output_tokens: 2_000,
            allow_tools: true,
        })
        .map_err(|error| error.message)?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

fn main() -> Result<(), String> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|error| error.to_string())?;
    let args: Value = serde_json::from_str(&input).map_err(|error| error.to_string())?;
    let encoded = match args["model"].as_str() {
        Some("gpt-6.2-sol") => encode(
            &Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None)?,
            &args,
        ),
        Some("deepseek-flash") => {
            // The adapter requires a private store whenever thinking is enabled.
            let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
            let replay = jiguang_platform::storage::replay::PrivateReplayStore::open(
                dir.path().join("unused"),
            )?;
            encode(
                &Messages::new(
                    MessagesVendor::DeepSeek,
                    DEEPSEEK_MESSAGES_ENDPOINT,
                    "deepseek-flash",
                    None,
                    MessagesThinking::Enabled,
                    Some(replay),
                )?,
                &args,
            )
        }
        Some("glm-5.4") => encode(
            &Messages::new(
                MessagesVendor::Anthropic,
                BIGMODEL_MESSAGES_ENDPOINT,
                "glm-5.4",
                None,
                MessagesThinking::Disabled,
                None,
            )?,
            &args,
        ),
        _ => Err("Model is outside the Stage A manifest.".into()),
    }?;
    println!("{encoded}");
    Ok(())
}
