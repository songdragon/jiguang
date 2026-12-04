use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{
        InputEstimateMethod, InputTokenEstimate, ModelAdapter, ModelError, ModelErrorKind as Kind,
        ModelReply, ModelTurn, Usage,
    },
};
use reqwest::{Client, StatusCode, Url};
use serde_json::{Value, json};

use super::protocol::{Sse, ToolBatch, connect, input_estimate, retry_after_ms, sanitize_code};

pub const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1/responses";
pub const DEEPSEEK_ENDPOINT: &str = "https://api.deepseek.com/responses";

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
}

impl Responses {
    pub fn new(endpoint: &str, model: &str, key: Option<String>) -> Result<Self, String> {
        Self::connect(Provider::OpenAi, endpoint, model, key)
    }

    pub fn for_deepseek(endpoint: &str, model: &str, key: Option<String>) -> Result<Self, String> {
        Self::connect(Provider::DeepSeek, endpoint, model, key)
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
        })
    }
}

impl ModelAdapter for Responses {
    fn client_id(&self) -> &'static str {
        "jiguang-responses-v1"
    }

    fn estimate_input_tokens(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        Some(input_estimate(prepared, InputEstimateMethod::EncodedBytes))
    }

    fn supports_receipt_calibration(&self) -> bool {
        matches!(self.provider, Provider::OpenAi)
            && self.url.as_str() == OPENAI_ENDPOINT
            && self.model == "gpt-6.2-sol"
    }

    fn prepare(&self, prepared: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        let mut instructions = Vec::new();
        let mut input = Vec::new();
        for item in &prepared.items {
            input.push(match item {
                PromptItem::Instructions(text) => {
                    instructions.push(*text);
                    continue;
                }
                PromptItem::Task(task) => json!({"role": "user", "content": encode(task)?}),
                PromptItem::TaskProjection(task) => json!({"role": "user", "content": encode(task)?}),
                PromptItem::SourceView(source) => json!({"role": "user", "content": encode(source)?}),
                PromptItem::ExactEditSource { text, .. } => json!({"role": "user", "content": text}),
                PromptItem::AssistantReplay(_) => return Err(ModelError::new(
                    Kind::ReplayUnavailable, "Responses cannot use this private assistant replay."
                )),
                PromptItem::ToolCall(call) => json!({
                    "type": "function_call", "call_id": call.call_id,
                    "name": call.name, "arguments": call.arguments,
                }),
                PromptItem::ToolResult { call_id, result } => json!({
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
        let strict = matches!(self.provider, Provider::OpenAi);
        let tools: Vec<_> = prepared
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function", "name": tool.name, "description": tool.description,
                    "strict": strict, "parameters": tool.parameters,
                })
            })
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
            }
            Provider::DeepSeek => {
                // DeepSeek Responses is stateless and ignores parallel_tool_calls.
                request["reasoning"] = json!({"effort": "none"});
            }
        }
        serde_json::to_vec(&request).map_err(encode_error)
    }
    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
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
            let kind = if code.is_some_and(context_error) {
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
            if let Some(result) = stream.push(&chunk, on_text).map_err(|mut error| {
                if let Some(id) = &request_id {
                    error.message.push_str(&format!(" Request ID {id}."));
                }
                error
            })? {
                return Ok(result);
            }
        }
        Err(ModelError::new(
            Kind::Retryable,
            "Responses stream ended without a terminal event.",
        ))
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
struct Stream(Sse);

impl Stream {
    fn push(
        &mut self,
        chunk: &[u8],
        on_text: &mut impl FnMut(&str),
    ) -> Result<Option<ModelReply>, ModelError> {
        self.0.push(chunk, "Responses", |data| {
            if data == b"[DONE]" {
                return Ok(None);
            }
            let event = serde_json::from_slice(data)
                .map_err(|_| ModelError::new(Kind::InvalidOutput, "Invalid Responses SSE JSON."))?;
            handle_event(&event, on_text)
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
            let error_kind = if context_error(code) {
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

fn context_error(code: &str) -> bool {
    matches!(
        code,
        "context_length_exceeded" | "context_window_exceeded" | "input_too_long"
    )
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
    fn rejects_an_entire_invalid_call_set() {
        let mut missing_id =
            write_call(r#"{"path":"a.rs","contents":"ok","expected_sha256":null}"#);
        missing_id.as_object_mut().unwrap().remove("call_id");
        let good = write_call(r#"{"path":"a.rs","contents":"ok","expected_sha256":null}"#);
        let mut malformed = write_call("{");
        malformed["call_id"] = json!("call_2");
        let clarification = json!({"type":"function_call", "status":"completed", "call_id":"call_2",
            "name":"request_input", "arguments": r#"{"message":"Please clarify"}"#});
        for output in [
            json!([good, malformed]),
            json!([good, good]),
            json!([clarification, good]),
            json!([write_call(
                r#"{"path":"a.rs","contents":"ok","unexpected":true}"#
            )]),
            json!([missing_id]),
        ] {
            let error = match Stream::default().push(&completed(output), &mut |_| {}) {
                Err(error) => error,
                Ok(_) => panic!("invalid tool call batch was accepted"),
            };
            assert_eq!(error.kind, Kind::InvalidOutput);
            assert_eq!(error.usage.unwrap().total(), 36);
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
