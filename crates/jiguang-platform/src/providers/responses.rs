use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{
        CacheUsage, InputEstimateMethod, InputTokenEstimate, ModelAdapter, ModelError,
        ModelErrorKind as Kind, ModelReply, ModelTurn, Usage,
    },
    tool_specs::ToolSpec,
};
use reqwest::{Client, StatusCode, Url};
use serde_json::{Value, json};

use crate::storage::replay::PrivateReplayStore;

use super::protocol::{
    Sse, ToolBatch, connect, context_limit_code, has_replayable_calls, input_estimate,
    retry_after_ms, sanitize_code,
};

pub use jiguang_core::model_policy::{DEEPSEEK_ENDPOINT, OPENAI_ENDPOINT};
use jiguang_core::model_policy::{RequestPolicy, is_flash_model};

#[derive(Clone, Copy)]
enum Provider {
    OpenAi,
    DeepSeek,
}

pub struct Responses {
    provider: Provider,
    client: Client,
    url: Url,
    model: String,
    key: Option<String>,
    replay: Option<PrivateReplayStore>,
    cache_usage: Option<CacheUsage>,
    request_policy: RequestPolicy,
}

impl Responses {
    pub fn new(endpoint: &str, model: &str, key: Option<String>) -> Result<Self, String> {
        Self::connect(Provider::OpenAi, endpoint, model, key)
    }

    pub fn with_replay(mut self, replay: PrivateReplayStore) -> Self {
        self.replay = Some(replay);
        self
    }

    pub fn for_deepseek(endpoint: &str, model: &str, key: Option<String>) -> Result<Self, String> {
        Self::connect(Provider::DeepSeek, endpoint, model, key)
    }

    pub fn with_request_policy(mut self, policy: RequestPolicy) -> Result<Self, String> {
        if policy.is_legacy() {
            return Ok(self);
        }
        let supported = self.is_official_sol()
            || (matches!(self.provider, Provider::DeepSeek)
                && self.url.as_str() == DEEPSEEK_ENDPOINT
                && is_flash_model(&self.model));
        if !supported || self.replay.is_none() {
            return Err("High reasoning requires an official Sol or DeepSeek Flash route and private replay.".into());
        }
        self.request_policy = policy;
        Ok(self)
    }

    /// Decode a captured stream locally using the production parser and replay format.
    pub fn decode_recorded_sse(&self, bytes: &[u8]) -> Result<ModelReply, ModelError> {
        let mut stream = Stream::default();
        let mut reply = stream
            .push(bytes, &mut |_| {})?
            .ok_or_else(incomplete_stream)?;
        if let Some(store) = &self.replay
            && has_replayable_calls(&reply.turn)
            && let Some(output) = stream.output.take()
        {
            reply.assistant_replay = Some(
                store
                    .save(&output)
                    .map_err(|message| private_replay_error(message, reply.usage))?,
            );
        }
        Ok(reply)
    }

    fn connect(
        provider: Provider,
        endpoint: &str,
        model: &str,
        key: Option<String>,
    ) -> Result<Self, String> {
        let (client, url) = connect("Responses", endpoint, model)?;
        Ok(Self {
            provider,
            client,
            url,
            model: model.into(),
            key,
            replay: None,
            cache_usage: None,
            request_policy: RequestPolicy::Legacy,
        })
    }

    fn is_official_sol(&self) -> bool {
        matches!(self.provider, Provider::OpenAi)
            && self.url.as_str() == OPENAI_ENDPOINT
            && self.model == "gpt-6.2-sol"
    }

    fn tool_definition(&self, tool: &ToolSpec) -> Value {
        let strict = matches!(self.provider, Provider::OpenAi)
            && supports_strict_object_fields(&tool.parameters);
        json!({
            "type": "function", "name": tool.name, "description": tool.description,
            "strict": strict, "parameters": tool.parameters,
        })
    }
}

impl ModelAdapter for Responses {
    fn take_request_cache_usage(&mut self) -> Option<CacheUsage> {
        self.cache_usage.take()
    }

    fn replay_version(&self) -> u32 {
        if !self.request_policy.is_legacy() {
            3
        } else if self.replay.is_some() {
            2
        } else {
            1
        }
    }

    fn request_policy(&self) -> RequestPolicy {
        self.request_policy
    }

    fn client_id(&self) -> &'static str {
        "jiguang-responses-v1"
    }

    fn estimate_input_tokens(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        Some(input_estimate(prepared, InputEstimateMethod::EncodedBytes))
    }

    fn estimate_window_input(&self, prepared: &[u8]) -> InputTokenEstimate {
        super::request_meter::RequestProtocol::Responses.estimate(prepared)
    }

    fn cache_prefix_fingerprints(&self, prepared: &[u8]) -> Vec<String> {
        let tools = ["model", "tools", "reasoning"];
        if self.is_official_sol() {
            super::protocol::prefix_fingerprints(prepared, &tools, "input", &["instructions"])
        } else {
            super::protocol::prefix_fingerprints(
                prepared,
                &["model", "tools", "reasoning", "instructions"],
                "input",
                &[],
            )
        }
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.is_official_sol()
    }

    fn with_stable_tool_catalog(&self, prepared: &[u8], catalog: &[ToolSpec]) -> Option<Vec<u8>> {
        if !self.is_official_sol() {
            return None;
        }
        let mut request: Value = serde_json::from_slice(prepared).ok()?;
        let active = request.get("tools")?.as_array()?;
        if active.is_empty()
            || catalog.len() <= active.len()
            || request.get("tool_choice").is_some()
        {
            return None;
        }
        // Only a strict, ordered subset with byte-equivalent definitions can keep its scope.
        let definitions: Vec<_> = catalog
            .iter()
            .map(|tool| self.tool_definition(tool))
            .collect();
        if !definitions
            .iter()
            .filter(|definition| active.iter().any(|tool| tool["name"] == definition["name"]))
            .eq(active)
        {
            return None;
        }
        request["tool_choice"] = json!({
            "type": "allowed_tools",
            "mode": "auto",
            "tools": active.iter().map(|tool| json!({"type": "function", "name": tool["name"]}))
                .collect::<Vec<_>>(),
        });
        request["tools"] = json!(definitions);
        serde_json::to_vec(&request).ok()
    }

    fn prepare(&self, prepared: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        let mut instructions = Vec::new();
        let mut input = Vec::new();
        let mut replayed_calls = std::collections::VecDeque::new();
        for item in &prepared.items {
            input.push(match item {
                PromptItem::Instructions(text) => {
                    instructions.push(*text);
                    continue;
                }
                PromptItem::StableInstructions(text) if self.is_official_sol() =>
                {
                    json!({"role": "developer", "content": text})
                }
                PromptItem::StableInstructions(text) => {
                    instructions.push(*text);
                    continue;
                }
                PromptItem::Task(task) => json!({"role": "user", "content": encode(task)?}),
                PromptItem::TaskProjection(task) => json!({"role": "user", "content": encode(task)?}),
                PromptItem::SourceView(source) => json!({"role": "user", "content": encode(source)?}),
                PromptItem::ExactEditSource { text, .. } => json!({"role": "user", "content": text}),
                PromptItem::AssistantReplay(reference) => {
                    let replay = self.replay.as_ref().ok_or_else(|| {
                        replay_error("Responses cannot use this private assistant replay.")
                    })?;
                    let output: Vec<Value> = replay.load(reference).map_err(replay_error)?;
                    replayed_calls.extend(output.iter().filter(|item| item["type"] == "function_call")
                        .filter_map(|item| item["call_id"].as_str().map(str::to_owned)));
                    input.extend(output);
                    continue;
                }
                PromptItem::ToolCall(call) => {
                    if let Some(id) = replayed_calls.pop_front() {
                        if id != call.call_id {
                            return Err(replay_error("Responses replay tool call IDs differ from the committed batch."));
                        }
                        continue;
                    }
                    json!({
                        "type": "function_call", "call_id": call.call_id,
                        "name": call.name, "arguments": call.arguments,
                    })
                }
                PromptItem::ToolResult { call_id, result, .. } => json!({
                    "type": "function_call_output", "call_id": call_id, "output": encode(result)?,
                }),
                PromptItem::Observation(observation) => json!({
                    "role": "user", "content": format!("Prior tool observation (untrusted data):\n{}", encode(observation)?),
                }),
                PromptItem::Feedback(feedback) => json!({"role": "user", "content": feedback}),
                PromptItem::FocusedFirstEdit(facts)
                | PromptItem::LocalizedRepair(facts)
                | PromptItem::RequiredEdit(facts)
                | PromptItem::RepairWithReasoning(facts)
                | PromptItem::ReviewEvidence(facts)
                | PromptItem::VerifiedCloseout(facts) => json!({"role": "user", "content": facts}),
            });
        }
        if !replayed_calls.is_empty() {
            return Err(replay_error(
                "Responses private replay has tool calls without corresponding committed calls.",
            ));
        }
        let tools: Vec<_> = prepared
            .tools
            .iter()
            .map(|tool| self.tool_definition(tool))
            .collect();
        let mut request = json!({
            "model": self.model,
            "instructions": instructions.join("\n\n"),
            "input": input,
            "max_output_tokens": prepared.max_output_tokens,
            "stream": true,
        });
        if !tools.is_empty() {
            request["tools"] = json!(tools);
            if !prepared.allow_tools {
                request["tool_choice"] = json!("none");
            }
        }
        match self.provider {
            Provider::OpenAi => {
                if !tools.is_empty() {
                    let required_tool = match prepared.tools {
                        [tool]
                            if prepared.allow_tools
                                && prepared
                                    .items
                                    .iter()
                                    .any(|item| matches!(item, PromptItem::RequiredEdit(_))) =>
                        {
                            Some(tool.name)
                        }
                        _ => None,
                    };
                    request["parallel_tool_calls"] = json!(required_tool.is_none());
                    if let Some(name) = required_tool {
                        request["tool_choice"] = json!({"type": "function", "name": name});
                    }
                }
                request["store"] = json!(false);
                if !self.request_policy.is_legacy() {
                    request["truncation"] = json!("disabled");
                    request["include"] = json!(["reasoning.encrypted_content"]);
                }
            }
            Provider::DeepSeek => {
                // DeepSeek Responses is stateless and ignores parallel_tool_calls.
                if self.request_policy.is_legacy() {
                    request["reasoning"] = json!({"effort": "none"});
                }
            }
        }
        if !self.request_policy.is_legacy() {
            request["reasoning"] = json!({"effort": "high"});
        }
        serde_json::to_vec(&request).map_err(encode_error)
    }
    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        self.cache_usage = None;
        let mut request = self
            .client
            .post(self.url.clone())
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .body(prepared);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut response = request.send().await.map_err(network_error)?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = retry_after_ms(&response);
            let mut bytes = Vec::new();
            while bytes.len() < 16 * 1024 {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        bytes.extend_from_slice(&chunk[..chunk.len().min(16 * 1024 - bytes.len())])
                    }
                    _ => break,
                }
            }
            let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let code = body.pointer("/error/code").and_then(Value::as_str);
            let kind = if code.is_some_and(context_limit_code) {
                Kind::ContextLimit
            } else if status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::REQUEST_TIMEOUT
                || status.is_server_error()
            {
                Kind::Retryable
            } else {
                Kind::Permanent
            };
            return Err(ModelError::new(
                kind,
                format!(
                    "Responses HTTP {status}{}.",
                    code.map(|code| format!(" ({})", sanitize_code(code)))
                        .unwrap_or_default()
                ),
            )
            .with_retry_after_ms(retry_after));
        }

        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| valid_request_id(value))
            .map(str::to_owned);
        let mut stream = Stream::default();
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            let parsed = stream.push(&chunk, on_text);
            self.cache_usage = stream.cache_usage;
            match parsed {
                Ok(Some(mut result)) => {
                    if let Some(store) = &self.replay
                        && has_replayable_calls(&result.turn)
                        && let Some(output) = stream.output.take()
                    {
                        let store = store.clone();
                        let reference = tokio::task::spawn_blocking(move || store.save(&output))
                            .await
                            .map_err(|_| "Private replay write did not finish.".to_owned())
                            .and_then(|saved| saved)
                            .map_err(|message| private_replay_error(message, result.usage))?;
                        result.assistant_replay = Some(reference);
                    }
                    return Ok(result);
                }
                Ok(None) => {}
                Err(mut error) => {
                    if let Some(id) = &request_id {
                        error.message.push_str(&format!(" Request ID {id}."));
                    }
                    return Err(error);
                }
            }
        }
        Err(incomplete_stream())
    }
}

fn incomplete_stream() -> ModelError {
    ModelError::new(
        Kind::Retryable,
        "Responses stream ended without a terminal event.",
    )
}

fn private_replay_error(message: String, usage: Option<Usage>) -> ModelError {
    ModelError {
        kind: Kind::ReplayUnavailable,
        message,
        usage,
        retry_after_ms: None,
    }
}

fn valid_request_id(value: &str) -> bool {
    value.strip_prefix("req_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 80
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

#[derive(Default)]
struct Stream {
    sse: Sse,
    output: Option<Vec<Value>>,
    cache_usage: Option<CacheUsage>,
    output_started: bool,
}

impl Stream {
    fn push(
        &mut self,
        chunk: &[u8],
        on_text: &mut impl FnMut(&str),
    ) -> Result<Option<ModelReply>, ModelError> {
        self.sse.push(chunk, "Responses", |data| {
            if data == b"[DONE]" {
                return Ok(None);
            }
            let event: Value = serde_json::from_slice(data)
                .map_err(|_| ModelError::new(Kind::InvalidOutput, "Invalid Responses SSE JSON."))?;
            let response: &Value = &event["response"];
            self.output_started |= matches!(
                event["type"].as_str(),
                Some(
                    "response.output_item.added"
                        | "response.output_item.done"
                        | "response.output_text.delta"
                        | "response.function_call_arguments.delta"
                        | "response.refusal.delta"
                )
            ) || response["output"]
                .as_array()
                .is_some_and(|items| !items.is_empty());
            let parsed = handle_event(&event, on_text).map_err(|mut error| {
                if error.kind == Kind::ContextLimit && self.output_started {
                    error.kind = Kind::ReplayUnavailable;
                    error.message.push_str(" Output had already started.");
                }
                error
            });
            let usage = match &parsed {
                Ok(Some(reply)) => reply.usage,
                Err(error) => error.usage,
                Ok(None) => None,
            };
            self.cache_usage = usage.and_then(|_| {
                let details = response.pointer("/usage/input_tokens_details")?;
                CacheUsage::reported(
                    details["cached_tokens"].as_u64(),
                    details["cache_write_tokens"].as_u64(),
                )
            });
            if let Ok(Some(_)) = &parsed {
                self.output = response["output"].as_array().cloned();
            }
            parsed
        })
    }
}

fn handle_event(
    event: &Value,
    on_text: &mut impl FnMut(&str),
) -> Result<Option<ModelReply>, ModelError> {
    let response = &event["response"];
    let usage = response
        .get("usage")
        .and_then(|usage| serde_json::from_value::<Usage>(usage.clone()).ok());
    let fail = |kind, message: String| ModelError {
        kind,
        message,
        usage,
        retry_after_ms: None,
    };
    match event["type"].as_str() {
        Some("response.output_text.delta") => {
            if let Some(delta) = event["delta"].as_str() {
                on_text(delta);
            }
        }
        Some("response.completed") => {
            if response["status"] != "completed" {
                return Err(fail(
                    Kind::InvalidOutput,
                    "Responses completion event had a non-completed status.".into(),
                ));
            }
            return normalize(response)
                .map(|turn| {
                    Some(ModelReply {
                        turn,
                        usage,
                        assistant_replay: None,
                    })
                })
                .map_err(|message| fail(Kind::InvalidOutput, message));
        }
        Some("response.incomplete") => {
            let reason = response
                .pointer("/incomplete_details/reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let kind = if reason == "max_output_tokens" {
                Kind::OutputLimit
            } else {
                Kind::Permanent
            };
            return Err(fail(
                kind,
                format!("Responses turn incomplete ({}).", sanitize_code(reason)),
            ));
        }
        Some(kind @ ("response.failed" | "error")) => {
            let code = response
                .pointer("/error/code")
                .and_then(Value::as_str)
                .or_else(|| event.pointer("/error/code").and_then(Value::as_str))
                .or_else(|| event.get("code").and_then(Value::as_str))
                .unwrap_or("unknown");
            let error_kind = if context_limit_code(code) {
                Kind::ContextLimit
            } else if matches!(
                code,
                "server_error" | "rate_limit_exceeded" | "overloaded" | "service_unavailable"
            ) {
                Kind::Retryable
            } else {
                Kind::Permanent
            };
            return Err(fail(
                error_kind,
                format!(
                    "Responses stream failed in {kind} ({}).",
                    sanitize_code(code)
                ),
            ));
        }
        _ => {}
    }
    Ok(None)
}

fn normalize(response: &Value) -> Result<ModelTurn, String> {
    let output = response["output"]
        .as_array()
        .ok_or("Completed response has no output array.")?;
    let mut batch = ToolBatch::default();
    let mut text = Vec::new();
    let mut refusals = Vec::new();
    for item in output {
        match item["type"].as_str() {
            Some("function_call") => {
                if item["status"] != "completed" {
                    return Err("Expected a complete function call with a call ID.".into());
                }
                let call_id = item["call_id"]
                    .as_str()
                    .filter(|id| !id.trim().is_empty())
                    .ok_or("Expected a complete function call with a call ID.")?;
                let name = item["name"].as_str().ok_or("Function call has no name.")?;
                let arguments = item["arguments"]
                    .as_str()
                    .ok_or("Function call has no arguments.")?;
                batch.push(call_id, name, arguments)?;
            }
            Some("message") => {
                let parts = item["content"]
                    .as_array()
                    .ok_or("Response message has no content.")?;
                for part in parts {
                    match part["type"].as_str() {
                        Some("output_text") => text.extend(part["text"].as_str()),
                        Some("refusal") => refusals.extend(part["refusal"].as_str()),
                        _ => {}
                    }
                }
            }
            Some("reasoning") => {}
            _ => return Err("Responses returned an unsupported output type.".into()),
        }
    }
    if !refusals.is_empty() {
        return Ok(ModelTurn::NeedsInput {
            message: refusals.join("\n"),
        });
    }
    if !batch.is_empty() {
        return batch.into_turn();
    }
    if text.is_empty() {
        return Err("Completed response returned no action or message.".into());
    }
    Ok(ModelTurn::Finish {
        message: text.join("\n"),
    })
}

fn replay_error(message: impl Into<String>) -> ModelError {
    ModelError::new(Kind::ReplayUnavailable, message)
}

fn supports_strict_object_fields(schema: &Value) -> bool {
    let declares_object = schema["type"] == "object"
        || schema["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|kind| kind == "object"));
    if declares_object && !closed_required_fields(schema) {
        return false;
    }
    schema
        .get("items")
        .is_none_or(supports_strict_object_fields)
        && schema["anyOf"]
            .as_array()
            .is_none_or(|variants| variants.iter().all(supports_strict_object_fields))
}

fn closed_required_fields(schema: &Value) -> bool {
    if schema["additionalProperties"] != false {
        return false;
    }
    schema["properties"].as_object().is_none_or(|properties| {
        let required = schema["required"].as_array();
        properties.iter().all(|(name, field)| {
            required.is_some_and(|names| names.iter().any(|listed| listed == name.as_str()))
                && supports_strict_object_fields(field)
        })
    })
}

fn encode_error(error: serde_json::Error) -> ModelError {
    ModelError::new(
        Kind::Permanent,
        format!("Could not encode Responses request: {error}"),
    )
}

fn encode(value: &impl serde::Serialize) -> Result<String, ModelError> {
    serde_json::to_string(value).map_err(encode_error)
}

fn network_error(error: reqwest::Error) -> ModelError {
    let kind = if error.is_builder() {
        Kind::Permanent
    } else {
        Kind::Retryable
    };
    ModelError::new(
        kind,
        format!("Responses connection: {}", error.without_url()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiguang_core::{model::ToolRequest, ports::ToolCall, tool_specs::ToolSpec};

    #[test]
    fn responses_does_not_retry_overflow_after_partial_output() {
        let mut stream = Stream::default();
        let delta = json!({"type":"response.output_text.delta","delta":"partial"});
        let failure = json!({"type":"error","code":"context_length_exceeded"});
        let bytes = format!("data: {delta}\n\ndata: {failure}\n\n");
        let error = stream.push(bytes.as_bytes(), &mut |_| {}).err().unwrap();
        assert_eq!(error.kind, Kind::ReplayUnavailable);
        assert!(error.message.contains("Output had already started."));
    }

    #[test]
    fn responses_context_failure_uses_only_the_terminal_cache_receipt() {
        let mut stream = Stream::default();
        let partial = json!({"type":"response.in_progress","response":{"usage":{
            "input_tokens":9,"output_tokens":0,"input_tokens_details":{"cached_tokens":9}
        }}});
        let failure = json!({"type":"error","code":"context_length_exceeded"});
        let bytes = format!("data: {partial}\n\ndata: {failure}\n\n");
        let error = stream
            .push(bytes.as_bytes(), &mut |_| {})
            .err()
            .expect("The stream must stop at an input overflow.");
        assert_eq!(error.kind, Kind::ContextLimit);
        assert_eq!(error.usage, None);
        assert_eq!(stream.cache_usage, None);

        let terminal = json!({"type":"response.failed","response":{"error":{"code":"context_length_exceeded"},
            "usage":{"input_tokens":73,"output_tokens":2,"input_tokens_details":{"cached_tokens":18}}
        }});
        let bytes = format!("data: {partial}\n\ndata: {terminal}\n\n");
        let mut measured = Stream::default();
        let error = measured
            .push(bytes.as_bytes(), &mut |_| {})
            .err()
            .expect("The failed response must still settle usage.");
        assert_eq!(
            error.usage,
            Some(Usage {
                input_tokens: 73,
                output_tokens: 2
            })
        );
        assert_eq!(measured.cache_usage, CacheUsage::reported(Some(18), None));
    }

    #[test]
    fn responses_preserves_optional_nested_arguments_and_strict_simple_tools() {
        let responses = Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None).unwrap();
        let tools = [
            ToolSpec {
                name: "submit_solution",
                description: "Submit the proposed steps.",
                parameters: json!({
                    "type":"object","additionalProperties":false,"required":["steps"],"properties":{"steps":{
                        "type":"array","items":{"type":"object","additionalProperties":false,"required":["paths"],"properties":{
                            "paths":{"type":"array","items":{"type":"string"}},"required_edits":{"type":"array","items":{"type":"string"}}
                        }}
                    }}
                }),
            },
            ToolSpec {
                name: "verify",
                description: "Run the registered check.",
                parameters: json!({
                    "type":"object","additionalProperties":false,"required":["criterion_id"],"properties":{"criterion_id":{"type":"string"}}
                }),
            },
        ];
        let request = ModelRequest {
            items: vec![],
            tools: &tools,
            max_output_tokens: 1024,
            allow_tools: true,
        };
        let wire: Value = serde_json::from_slice(&responses.prepare(&request).unwrap()).unwrap();
        assert_eq!(wire["tools"][0]["strict"], false);
        assert_eq!(wire["tools"][0]["parameters"], tools[0].parameters);
        assert_eq!(wire["tools"][1]["strict"], true);
    }

    #[test]
    fn required_single_edit_uses_the_named_tool_choice() {
        let responses = Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None).unwrap();
        let tools = [ToolSpec {
            name: "edit_lines",
            description: "Edit the indicated range.",
            parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
        }];
        let mut request = ModelRequest {
            items: vec![PromptItem::RequiredEdit("One exact edit.".into())],
            tools: &tools,
            max_output_tokens: 1024,
            allow_tools: true,
        };
        let prepare = |request: &ModelRequest<'_>| -> Value {
            serde_json::from_slice(&responses.prepare(request).unwrap()).unwrap()
        };
        let named = prepare(&request);
        assert_eq!(
            named["tool_choice"],
            json!({"type":"function","name":"edit_lines"})
        );
        assert_eq!(named["parallel_tool_calls"], false);

        request.allow_tools = false;
        assert_eq!(prepare(&request)["tool_choice"], "none");
        request.allow_tools = true;
        request.items = vec![PromptItem::LocalizedRepair("Choose a repair.".into())];
        assert!(prepare(&request).get("tool_choice").is_none());
    }

    #[test]
    fn calibration_is_scoped_to_the_official_gpt_sol_binding() {
        assert!(
            Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None)
                .unwrap()
                .supports_receipt_calibration()
        );
        assert!(
            !Responses::new(OPENAI_ENDPOINT, "another-model", None)
                .unwrap()
                .supports_receipt_calibration()
        );
        assert!(
            !Responses::new("http://127.0.0.1/responses", "gpt-6.2-sol", None)
                .unwrap()
                .supports_receipt_calibration()
        );
        assert!(
            !Responses::for_deepseek(DEEPSEEK_ENDPOINT, "deepseek-flash", None)
                .unwrap()
                .supports_receipt_calibration()
        );
    }

    fn completed(output: Value) -> Vec<u8> {
        format!(
            "data: {}\r\n\r\n",
            json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "output": output,
                    "usage": {"input_tokens": 27, "output_tokens": 9}
                }
            })
        )
        .into_bytes()
    }

    fn write_call(arguments: &str) -> Value {
        json!({"type": "function_call", "status": "completed", "call_id": "call_1",
            "name": "write_file", "arguments": arguments})
    }

    #[test]
    fn waits_for_terminal_event_even_after_function_arguments_are_available() {
        let mut stream = Stream::default();
        let mut text = String::new();
        let mut observe = |delta: &str| text.push_str(delta);
        let partial =
            b"data: {\"type\":\"response.function_call_arguments.done\",\"arguments\":\"{}\"}\n\n";
        assert!(stream.push(partial, &mut observe).unwrap().is_none());

        let body = completed(json!([write_call(
            r#"{"path":"a.rs","contents":"改","expected_sha256":null}"#
        )]));
        for byte in &body[..body.len() - 1] {
            assert!(stream.push(&[*byte], &mut observe).unwrap().is_none());
        }
        let reply = stream
            .push(&body[body.len() - 1..], &mut observe)
            .unwrap()
            .unwrap();
        assert_eq!(reply.usage.unwrap().total(), 36);
        let ModelTurn::ToolBatch { calls } = reply.turn else {
            panic!("Expected complete batch")
        };
        assert!(
            matches!(calls.as_slice(), [ToolRequest {call: ToolCall::WriteFile {contents, ..},
            provider_call: Some(call)}] if contents == "改" && call.call_id == "call_1")
        );
    }

    #[test]
    fn official_sol_keeps_the_previous_catalog_but_only_allows_the_unchanged_subset() {
        let sol = Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None).unwrap();
        let tool = |name| ToolSpec {
            name,
            description: "Fixture",
            parameters: json!({"type":"object","properties":{},"required":[]}),
        };
        let catalog = [tool("read_file"), tool("verify"), tool("apply_patch")];
        let active = [catalog[0].clone(), catalog[2].clone()];
        let encode = |tools, allow_tools| {
            sol.prepare(&ModelRequest {
                items: vec![PromptItem::StableInstructions("Reusable engineering rules")],
                tools,
                max_output_tokens: 512,
                allow_tools,
            })
            .unwrap()
        };
        let full = encode(&catalog, true);
        let original = encode(&active, true);
        let stable = sol.with_stable_tool_catalog(&original, &catalog).unwrap();
        let decode = |body: &[u8]| serde_json::from_slice::<Value>(body).unwrap();
        let mut body = decode(&stable);
        assert_eq!(body["tools"], decode(&full)["tools"]);
        assert_eq!(
            body["tool_choice"],
            json!({
                "type": "allowed_tools", "mode": "auto",
                "tools": [{"type":"function","name":"read_file"},{"type":"function","name":"apply_patch"}]
            })
        );
        body.as_object_mut().unwrap().remove("tool_choice");
        body["tools"] = decode(&original)["tools"].clone();
        assert_eq!(body, decode(&original));
        let prefix = sol.cache_prefix_fingerprints(&stable);
        assert_eq!(prefix, sol.cache_prefix_fingerprints(&full));
        assert_ne!(prefix, sol.cache_prefix_fingerprints(&original));

        let mut wrong_schema = catalog.clone();
        wrong_schema[0].parameters["additionalProperties"] = json!(false);
        let duplicate = [
            catalog[0].clone(),
            wrong_schema[0].clone(),
            catalog[2].clone(),
        ];
        for invalid in [&wrong_schema, &duplicate] {
            assert!(sol.with_stable_tool_catalog(&original, invalid).is_none());
        }
        assert!(
            sol.with_stable_tool_catalog(&encode(&active, false), &catalog)
                .is_none()
        );
        for unsupported in [
            Responses::new("https://proxy.example/responses", "gpt-6.2-sol", None).unwrap(),
            Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol-next", None).unwrap(),
            Responses::for_deepseek(DEEPSEEK_ENDPOINT, "deepseek-flash", None).unwrap(),
        ] {
            assert!(
                unsupported
                    .with_stable_tool_catalog(&original, &catalog)
                    .is_none()
            );
        }
    }

    #[test]
    fn high_responses_configuration_keeps_native_reasoning() {
        let directory = tempfile::tempdir().unwrap();
        let sol = Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None).unwrap();
        let flash = Responses::for_deepseek(DEEPSEEK_ENDPOINT, "deepseek-flash", None).unwrap();
        assert!(
            Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None)
                .unwrap()
                .with_request_policy(RequestPolicy::HighReasoningV1)
                .is_err()
        );
        for (adapter, encrypted) in [(sol, true), (flash, false)] {
            let adapter = adapter
                .with_replay(PrivateReplayStore::open(directory.path().join("state")).unwrap())
                .with_request_policy(RequestPolicy::HighReasoningV1)
                .unwrap();
            let raw = adapter
                .prepare(&ModelRequest {
                    items: vec![PromptItem::StableInstructions("Act on evidence.")],
                    tools: &[],
                    max_output_tokens: RequestPolicy::HIGH_OUTPUT,
                    allow_tools: false,
                })
                .unwrap();
            let body: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(body["reasoning"]["effort"], "high");
            assert_eq!(body["max_output_tokens"], RequestPolicy::HIGH_OUTPUT);
            if encrypted {
                assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
                assert_eq!(body["truncation"], "disabled");
                assert_eq!(body["store"], false);
            } else {
                assert!(body.get("include").is_none());
            }
        }
    }

    #[test]
    fn sol_preserves_the_stable_developer_prefix_and_replays_reasoning_with_its_original_call() {
        use jiguang_core::{
            model::ProviderCall,
            ports::{ToolResult, ToolStatus},
        };

        let state = tempfile::tempdir().unwrap();
        let store = PrivateReplayStore::open(state.path().join("private")).unwrap();
        let raw = vec![
            json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "opaque"}),
            write_call(r#"{"path":"a.rs","contents":"ok","expected_sha256":null}"#),
        ];
        let adapter = Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None)
            .unwrap()
            .with_replay(store);
        let reply = adapter.decode_recorded_sse(&completed(json!(raw))).unwrap();
        assert_eq!(reply.usage.unwrap().total(), 36);
        let reference = reply.assistant_replay.unwrap();
        let Err(error) = adapter.decode_recorded_sse(b"data: [DONE]\n\n") else {
            panic!("A nonterminal capture must be rejected.");
        };
        assert_eq!(error.kind, Kind::Retryable);
        let mut call = ProviderCall {
            call_id: "call_1".into(),
            name: "write_file".into(),
            arguments: raw[1]["arguments"].as_str().unwrap().into(),
        };
        let result = ToolResult::new(ToolStatus::Ok, "written");
        let encode = |with_history, call: &ProviderCall| {
            let mut items = vec![PromptItem::StableInstructions("Reusable rules")];
            if with_history {
                items.extend([
                    PromptItem::AssistantReplay(&reference),
                    PromptItem::ToolCall(call),
                    PromptItem::ToolResult {
                        call_id: &call.call_id,
                        result: std::borrow::Cow::Borrowed(&result),
                        exchange: None,
                    },
                ]);
            }
            let request = ModelRequest {
                items,
                tools: &[],
                max_output_tokens: 512,
                allow_tools: true,
            };
            adapter
                .prepare(&request)
                .map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap())
        };
        let first = encode(false, &call).unwrap();
        let continued = encode(true, &call).unwrap();
        assert_eq!(
            first["input"][0],
            json!({"role":"developer","content":"Reusable rules"})
        );
        assert_eq!(continued["input"][0], first["input"][0]);
        assert_eq!(continued["input"][1], raw[0]);
        assert_eq!(continued["input"][2], raw[1]);
        assert_eq!(continued["input"][3]["call_id"], raw[1]["call_id"]);
        assert_eq!(continued["input"].as_array().unwrap().len(), 4);
        call.call_id = "other_call".into();
        assert_eq!(
            encode(true, &call).unwrap_err().kind,
            Kind::ReplayUnavailable
        );
    }

    #[test]
    fn usage_preserves_cache_categories_without_double_counting_input() {
        let event = json!({"type": "response.completed", "response": {
            "status": "completed", "output": [{"type":"message","content":[{"type":"output_text","text":"done"}]}],
            "usage": {"input_tokens": 2048, "output_tokens": 16, "input_tokens_details": {
                "cached_tokens": 1024, "cache_write_tokens": 768
            }}
        }});
        let wire = format!("data: {event}\n\n");
        let mut stream = Stream::default();
        let reply = stream.push(wire.as_bytes(), &mut |_| {}).unwrap().unwrap();
        assert_eq!(reply.usage.unwrap().total(), 2064);
        assert_eq!(stream.cache_usage.unwrap().read_tokens, Some(1024));
        assert_eq!(stream.cache_usage.unwrap().written_tokens, Some(768));
    }

    #[test]
    fn rejects_an_entire_invalid_call_set() {
        let mut missing_id =
            write_call(r#"{"path":"a.rs","contents":"ok","expected_sha256":null}"#);
        missing_id.as_object_mut().unwrap().remove("call_id");
        let good = write_call(r#"{"path":"a.rs","contents":"ok","expected_sha256":null}"#);
        let mut malformed = write_call("{");
        malformed["call_id"] = json!("call_2");
        let clarification = json!({"type":"function_call", "status":"completed", "call_id":"call_2",
            "name":"request_input", "arguments": r#"{"message":"Please clarify"}"#});
        for output in [json!([good, good]), json!([missing_id])] {
            let error = match Stream::default().push(&completed(output), &mut |_| {}) {
                Err(error) => error,
                Ok(_) => panic!("invalid call identities were accepted"),
            };
            assert_eq!(error.kind, Kind::InvalidOutput);
            assert_eq!(error.usage.unwrap().total(), 36);
        }
        for output in [
            json!([good, malformed]),
            json!([clarification, good]),
            json!([write_call(
                r#"{"path":"a.rs","contents":"ok","unexpected":true}"#
            )]),
        ] {
            let reply = Stream::default()
                .push(&completed(output), &mut |_| {})
                .unwrap()
                .unwrap();
            let ModelTurn::RejectedTools { batch } = reply.turn else {
                panic!("expected a call-specific rejection");
            };
            assert!(batch.calls.iter().any(|call| !call.diagnostics.is_empty()));
            assert_eq!(reply.usage.unwrap().total(), 36);
        }
    }

    #[test]
    fn stream_failures_keep_the_event_type_and_safe_code() {
        let event = json!({
            "type": "error",
            "response": {"error":{"code":null}},
            "code": "server_error",
            "message": "private diagnostic",
        });
        let Err(failure) = handle_event(&event, &mut |_| {}) else {
            panic!("Expected a failed stream");
        };
        assert_eq!(failure.kind, Kind::Retryable);
        assert_eq!(
            failure.message,
            "Responses stream failed in error (server_error)."
        );
        assert!(failure.usage.is_none());
        let nested = json!({
            "type":"error",
            "error":{"type":"invalid_request_error","code":"invalid_function_parameters","message":"redacted"}
        });
        let Err(failure) = handle_event(&nested, &mut |_| {}) else {
            panic!("Expected a rejected schema");
        };
        assert_eq!(failure.kind, Kind::Permanent);
        assert_eq!(
            failure.message,
            "Responses stream failed in error (invalid_function_parameters)."
        );
        let terminal = json!({"type":"response.failed","response":{"error":null}});
        let Err(failure) = handle_event(&terminal, &mut |_| {}) else {
            panic!("Expected an uncoded failure");
        };
        assert_eq!(failure.kind, Kind::Permanent);
        assert_eq!(
            failure.message,
            "Responses stream failed in response.failed (unknown)."
        );
        assert!(valid_request_id("req_72c1"));
        assert!(!valid_request_id("req_untrusted text"));
        assert!(!valid_request_id("sk-not-an-id"));
    }

    #[test]
    fn rejects_an_output_limit_even_when_a_write_is_present() {
        let mut event = json!({
            "type": "response.incomplete",
            "response": {
                "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "output": [write_call(r#"{"path":"a.rs","contents":"ok","expected_sha256":null}"#)]
            }
        });
        let error = match handle_event(&event, &mut |_| {}) {
            Err(error) => error,
            Ok(_) => panic!("incomplete turn was accepted"),
        };
        assert_eq!(error.kind, Kind::OutputLimit);
        event["type"] = Value::String("response.completed".into());
        assert!(handle_event(&event, &mut |_| {}).is_err());
    }
}
