//! Offline request encoder for the JG-0226 cache probes.
use std::io::{self, Read};

use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{MessagesThinking, MessagesVendor, ModelAdapter, ModelBinding},
    model_policy::{
        BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, OPENAI_ENDPOINT, RequestPolicy,
    },
    tool_specs::ToolSpec,
};
use jiguang_platform::{
    providers::{messages::Messages, responses::Responses},
    storage::replay::PrivateReplayStore,
};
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
    let reasoning_probe = args["reasoning_probe"].as_bool().unwrap_or(false);
    let bytes = adapter
        .prepare(&ModelRequest {
            items: vec![
                PromptItem::StableInstructions(system),
                PromptItem::Feedback(prompt.into()),
            ],
            tools: if reasoning_probe { &[] } else { &tools },
            max_output_tokens: if reasoning_probe {
                RequestPolicy::HIGH_OUTPUT
            } else {
                2_000
            },
            allow_tools: !reasoning_probe,
        })
        .map_err(|error| error.message)?;
    let body = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if reasoning_probe {
        let wire = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        return Ok(
            json!({"body": body, "wire": wire, "estimate": adapter.estimate_window_input(&bytes)}),
        );
    }
    Ok(body)
}

fn encode_messages(
    vendor: MessagesVendor,
    endpoint: &str,
    model: &str,
    args: &Value,
) -> Result<Value, String> {
    let high = args["reasoning_probe"].as_bool().unwrap_or(false);
    if high || vendor == MessagesVendor::DeepSeek {
        // The adapter requires a private store whenever thinking is enabled.
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let replay = PrivateReplayStore::open(dir.path().join("unused"))?;
        let adapter = Messages::new(
            vendor,
            endpoint,
            model,
            None,
            MessagesThinking::Enabled,
            Some(replay),
        )?;
        let binding = ModelBinding::Messages {
            vendor,
            model: model.into(),
            endpoint: endpoint.into(),
            api_key_env: None,
            thinking: MessagesThinking::Enabled,
        };
        let adapter = if high {
            adapter.with_request_policy(RequestPolicy::for_coding(&binding))?
        } else {
            adapter
        };
        return encode(&adapter, args);
    }
    encode(
        &Messages::new(
            vendor,
            endpoint,
            model,
            None,
            MessagesThinking::Disabled,
            None,
        )?,
        args,
    )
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
        Some("deepseek-flash") => encode_messages(
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
            "deepseek-flash",
            &args,
        ),
        Some("glm-5.4") => encode_messages(
            MessagesVendor::Anthropic,
            BIGMODEL_MESSAGES_ENDPOINT,
            "glm-5.4",
            &args,
        ),
        _ => Err("Model is outside the Stage A manifest.".into()),
    }?;
    println!("{encoded}");
    Ok(())
}
