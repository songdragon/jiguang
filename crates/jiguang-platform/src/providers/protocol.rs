use std::{collections::HashSet, time::SystemTime};

use jiguang_core::{
    model::{
        InputEstimateMethod, InputTokenEstimate, MAX_TOOL_BATCH, ModelError,
        ModelErrorKind as Kind, ModelTurn, ProviderCall, ToolRequest,
    },
    ports::ToolCall,
    tool_specs::CREATE_FILE_TOOL,
    tool_validation::{
        DiagnosticCode, RejectedCall, RejectedToolBatch, ToolDiagnostic, argument_diagnostics,
        is_model_tool,
    },
};
use reqwest::{Client, Response, StatusCode, Url, header::RETRY_AFTER};
use serde::Deserialize;
use serde_json::Value;

const STREAM_LIMIT: usize = 8 * 1024 * 1024;

pub(super) fn context_limit_code(code: &str) -> bool {
    matches!(
        code,
        "context_length_exceeded" | "context_window_exceeded" | "input_too_long"
    )
}

pub(super) fn retry_after_ms(response: &Response) -> Option<u64> {
    if !matches!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
    ) {
        return None;
    }
    let value = response.headers().get(RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after(value.trim(), SystemTime::now())
}

fn parse_retry_after(value: &str, received: SystemTime) -> Option<u64> {
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(
            value
                .parse::<u64>()
                .unwrap_or(u64::MAX)
                .saturating_mul(1000),
        );
    }
    let delay = httpdate::parse_http_date(value)
        .ok()?
        .duration_since(received)
        .unwrap_or_default();
    Some(
        delay
            .as_nanos()
            .div_ceil(1_000_000)
            .try_into()
            .unwrap_or(u64::MAX),
    )
}

#[cfg(test)]
mod retry_after_tests {
    use super::parse_retry_after;
    use std::time::{Duration, SystemTime};

    #[test]
    fn parses_delta_seconds_and_http_dates_as_minimum_delays() {
        let date = "Sun, 06 Nov 1994 08:49:37 GMT";
        let at_date = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
        assert_eq!(parse_retry_after("5", at_date), Some(5000));
        assert_eq!(
            parse_retry_after(date, at_date - Duration::from_micros(1_499_500)),
            Some(1500)
        );
        assert_eq!(
            parse_retry_after(date, at_date + Duration::from_secs(1)),
            Some(0)
        );
        assert_eq!(
            parse_retry_after("99999999999999999999999999", at_date),
            Some(u64::MAX)
        );
        for invalid in ["", "-10", "+10", "1.5", "tomorrow"] {
            assert_eq!(parse_retry_after(invalid, at_date), None);
        }
    }
}

pub(super) fn input_estimate(prepared: &[u8], method: InputEstimateMethod) -> InputTokenEstimate {
    let bytes = prepared.len() as u64;
    let tokens = match method {
        InputEstimateMethod::EncodedBytes
        | InputEstimateMethod::ReceiptCalibrated
        | InputEstimateMethod::RenderedInput => bytes,
        // Observed Messages workloads used at most 0.322 tokens per encoded byte.
        InputEstimateMethod::DeepSeekV4ProMessages | InputEstimateMethod::DeepSeekFlashMessages => {
            bytes.div_ceil(2)
        }
        // Compact Flash requests retain verified source and the original instruction text.
        // The narrow estimate includes margin over the local DeepSeek tokenizer audit.
        InputEstimateMethod::DeepSeekFlashCompactRepair => bytes.saturating_mul(5).div_ceil(16),
        InputEstimateMethod::DeepSeekFlashCompactReview => {
            // Price ASCII at 0.35 tokens per byte and keep the standard margin for other text.
            let non_ascii = prepared.iter().filter(|byte| !byte.is_ascii()).count() as u64;
            bytes
                .saturating_mul(7)
                .saturating_add(non_ascii.saturating_mul(3))
                .div_ceil(20)
        }
    };
    InputTokenEstimate::new(tokens.saturating_add(128), method)
}

/// A local estimate of rendered text and framing. JSON transport escaping and
/// output controls do not consume the same input space as messages and schemas.
pub(super) fn estimate_rendered_input(prepared: &[u8], sections: &[&str]) -> InputTokenEstimate {
    let Ok(body) = serde_json::from_slice::<Value>(prepared) else {
        return input_estimate(prepared, InputEstimateMethod::EncodedBytes);
    };
    estimate_rendered_fields(&body, sections)
}

pub(super) fn estimate_rendered_fields(body: &Value, sections: &[&str]) -> InputTokenEstimate {
    let tokens = sections
        .iter()
        .map(|key| content_tokens(&body[*key]))
        .sum::<u64>();
    let uncertainty_tokens = tokens.div_ceil(16);
    InputTokenEstimate {
        tokens: tokens + uncertainty_tokens + 256,
        method: InputEstimateMethod::RenderedInput,
        uncertainty_tokens,
    }
}

/// Diagnose local changes to the model-facing input without persisting its contents.
pub(super) fn prefix_fingerprints(
    prepared: &[u8],
    leading: &[&str],
    history: &str,
    trailing: &[&str],
) -> Vec<String> {
    use crate::storage::artifacts::sha256;

    let Ok(body) = serde_json::from_slice::<Value>(prepared) else {
        return Vec::new();
    };
    let mut fingerprint = String::new();
    leading
        .iter()
        .map(|key| &body[*key])
        .chain(body[history].as_array().into_iter().flatten())
        .chain(trailing.iter().filter_map(|key| {
            body.get(*key)
                .filter(|item| !item.is_null() && item.as_str() != Some(""))
        }))
        .map(|block| {
            let mut bytes = fingerprint.as_bytes().to_vec();
            bytes.extend(block.to_string().into_bytes());
            fingerprint = sha256(&bytes);
            fingerprint.clone()
        })
        .collect()
}

fn content_tokens(value: &Value) -> u64 {
    match value {
        Value::String(text) => text_tokens(text),
        Value::Array(items) => items.iter().map(content_tokens).sum::<u64>() + 8,
        Value::Object(fields) => {
            fields
                .iter()
                .map(|(key, value)| text_tokens(key) + 2 + content_tokens(value))
                .sum::<u64>()
                + 8
        }
        Value::Null => 0,
        other => text_tokens(&other.to_string()),
    }
}

fn text_tokens(text: &str) -> u64 {
    // Price punctuation independently and allow byte-heavy Unicode to cost more than one token.
    let mut tokens = 0;
    let mut run = 0u64;
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            run += 1;
        } else {
            tokens += run.div_ceil(3);
            run = 0;
            tokens += match character {
                '\n' => 1,
                ' ' | '\t' => 0,
                character => (character.len_utf8() as u64).div_ceil(2),
            };
        }
    }
    tokens
        + run.div_ceil(3)
        + (text.bytes().filter(|b| matches!(b, b' ' | b'\t')).count() as u64).div_ceil(4)
}

pub(super) fn connect(
    protocol: &str,
    endpoint: &str,
    model: &str,
) -> Result<(Client, Url), String> {
    let url = Url::parse(endpoint).map_err(|error| format!("{protocol} endpoint: {error}"))?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if (url.scheme() != "https" && !(loopback && url.scheme() == "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
    {
        return Err(format!(
            "Use an HTTPS {protocol} endpoint or loopback HTTP without embedded credentials, query or fragment."
        ));
    }
    if model.trim().is_empty() {
        return Err("Provide a model ID.".into());
    }
    let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
    if loopback {
        builder = builder.no_proxy();
    }
    let client = builder
        .build()
        .map_err(|error| format!("{protocol} client: {error}"))?;
    Ok((client, url))
}

#[derive(Default)]
pub(super) struct Sse {
    line: Vec<u8>,
    data: Vec<u8>,
    received: usize,
}

impl Sse {
    pub(super) fn push<T>(
        &mut self,
        chunk: &[u8],
        protocol: &str,
        mut frame: impl FnMut(&[u8]) -> Result<Option<T>, ModelError>,
    ) -> Result<Option<T>, ModelError> {
        self.received = self.received.saturating_add(chunk.len());
        if self.received > STREAM_LIMIT {
            return Err(ModelError::new(
                Kind::InvalidOutput,
                format!("{protocol} stream exceeded 8 MiB."),
            ));
        }
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            if part.last() != Some(&b'\n') {
                continue;
            }
            let line = &self.line[..self.line.len() - 1];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(data);
            } else if line.is_empty() && !self.data.is_empty() {
                let reply = frame(&self.data)?;
                self.data.clear();
                if reply.is_some() {
                    return Ok(reply);
                }
            }
            self.line.clear();
        }
        Ok(None)
    }
}

pub(super) fn has_replayable_calls(turn: &jiguang_core::model::ModelTurn) -> bool {
    use jiguang_core::model::ModelTurn;
    match turn {
        ModelTurn::Tool(_) | ModelTurn::ToolBatch { .. } => true,
        ModelTurn::RejectedTools { batch } => batch.native_replay,
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct ToolBatch {
    calls: Vec<ToolRequest>,
    records: Vec<RejectedCall>,
    seen_ids: HashSet<String>,
    user_input: Option<(usize, String)>,
    portable_only: bool,
}

impl ToolBatch {
    pub(super) fn push(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &str,
    ) -> Result<(), String> {
        if call_id.trim().is_empty() || name.trim().is_empty() {
            return Err("Expected a complete function call with a name and call ID.".into());
        }
        if !self.seen_ids.insert(call_id.into()) {
            return Err("Tool batch contains a duplicate call ID.".into());
        }
        if self.seen_ids.len() > MAX_TOOL_BATCH {
            return Err(format!(
                "Limit each response to {MAX_TOOL_BATCH} tool calls."
            ));
        }
        let call = ProviderCall {
            call_id: call_id.into(),
            name: name.into(),
            arguments: arguments.into(),
        };
        let mut diagnostics = Vec::new();
        match parse_call(name, &call.arguments) {
            Ok(ParsedCall::Tool(tool)) => self.calls.push(ToolRequest {
                call: tool,
                provider_call: Some(call.clone()),
            }),
            Ok(ParsedCall::UserInput(message)) if self.user_input.is_none() => {
                self.user_input = Some((self.records.len(), message));
            }
            Ok(ParsedCall::UserInput(_)) => diagnostics.push(ToolDiagnostic::new(
                DiagnosticCode::Preconditions,
                "",
                "Request user input in a separate response.",
            )),
            Err(issues) => {
                self.portable_only |= issues.iter().any(|issue| {
                    matches!(
                        issue.code,
                        DiagnosticCode::InvalidJson | DiagnosticCode::UnavailableTool
                    )
                });
                diagnostics = issues;
            }
        }
        self.records.push(RejectedCall {
            name: sanitize_code(name),
            diagnostics,
            provider_call: Some(call),
            draft: None,
        });
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub(super) fn into_turn(mut self) -> Result<ModelTurn, String> {
        if let Some((index, message)) = self.user_input {
            if self.records.len() == 1 {
                return Ok(ModelTurn::NeedsInput { message });
            }
            self.records[index].diagnostics.push(ToolDiagnostic::new(
                DiagnosticCode::Preconditions,
                "",
                "Request user input in a separate response.",
            ));
        }
        if self.records.iter().any(|call| !call.diagnostics.is_empty()) {
            return Ok(ModelTurn::RejectedTools {
                batch: RejectedToolBatch {
                    calls: self.records,
                    native_replay: !self.portable_only,
                },
            });
        }
        if self.calls.is_empty() {
            return Err("Completed response returned no tool calls.".into());
        }
        Ok(ModelTurn::ToolBatch { calls: self.calls })
    }
}

enum ParsedCall {
    Tool(ToolCall),
    UserInput(String),
}

fn parse_call(name: &str, raw: &str) -> Result<ParsedCall, Vec<ToolDiagnostic>> {
    if !is_model_tool(name) {
        return Err(vec![ToolDiagnostic::new(
            DiagnosticCode::UnavailableTool,
            "",
            "This tool is unavailable. Choose a tool from the current request's definitions.",
        )]);
    }
    let input: Value = serde_json::from_str(raw).map_err(|error| {
        vec![ToolDiagnostic::new(
            DiagnosticCode::InvalidJson,
            "",
            format!(
                "Supply a JSON object. Invalid JSON at line {}, column {}.",
                error.line(),
                error.column()
            ),
        )]
    })?;
    if !input.is_object() {
        return Err(vec![ToolDiagnostic::new(
            DiagnosticCode::InvalidJson,
            "",
            "Supply a JSON object for the tool arguments.",
        )]);
    }
    if name == "request_input" {
        return input["message"]
            .as_str()
            .filter(|message| {
                !message.trim().is_empty()
                    && input.as_object().is_some_and(|fields| fields.len() == 1)
            })
            .map(|message| ParsedCall::UserInput(message.into()))
            .ok_or_else(|| argument_diagnostics(name, &input, "Provide only a nonempty message."));
    }
    let decoded = if name == CREATE_FILE_TOOL {
        decode_creation(input.clone())
    } else {
        decode_tool(name, input.clone())
    };
    decoded
        .map(ParsedCall::Tool)
        .map_err(|fallback| argument_diagnostics(name, &input, &fallback))
}

fn decode_creation(arguments: Value) -> Result<ToolCall, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CreateFile {
        path: String,
        contents: String,
    }
    let CreateFile { path, contents } = serde_json::from_value(arguments)
        .map_err(|_| "create_file requires exactly two strings, path and contents.")?;
    Ok(ToolCall::WriteFile {
        path,
        contents,
        expected_sha256: None,
    })
}

fn decode_tool(name: &str, mut arguments: Value) -> Result<ToolCall, String> {
    if name == "submit_solution" {
        return jiguang_core::solution::decode_submission(&arguments);
    }
    let fields = arguments
        .as_object_mut()
        .ok_or("Function arguments must be an object.")?;
    if fields.contains_key("solution_step") {
        return Err("solution_step is reserved for runtime solution dispatch.".into());
    }
    if fields
        .insert("tool".into(), Value::String(name.into()))
        .is_some()
    {
        return Err("Function arguments contain a reserved field.".into());
    }
    serde_json::from_value(arguments).map_err(|_| match name {
        "apply_patch" => "Invalid parameters for apply_patch. Supply an edits array. Each object has exactly four string fields: path, expected_sha256, old, and new.".into(),
        "edit_file" => "Invalid parameters for edit_file. Supply path, integer version_id, and an edits array of old/new string pairs.".into(),
        "edit_lines" => "Invalid parameters for edit_lines. Supply integer version_id, start_line, end_line, and a new string.".into(),
        _ => format!("Invalid parameters for {}.", sanitize_code(name)),
    })
}

pub(super) fn sanitize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(80)
        .collect()
}

#[cfg(test)]
mod tool_tests {
    use super::*;

    #[test]
    fn creation_preserves_the_provider_call_and_requires_file_absence() {
        let arguments = r#"{"path":"tests/sample.rs","contents":"// fixture"}"#;
        let mut batch = ToolBatch::default();
        batch
            .push("creation-1", CREATE_FILE_TOOL, arguments)
            .unwrap();
        let ModelTurn::ToolBatch { calls } = batch.into_turn().unwrap() else {
            panic!("expected the creation batch");
        };
        let [request] = calls.as_slice() else {
            panic!("expected one tool call");
        };
        assert_eq!(
            request.call,
            ToolCall::WriteFile {
                path: "tests/sample.rs".into(),
                contents: "// fixture".into(),
                expected_sha256: None,
            }
        );
        let raw = request.provider_call.as_ref().unwrap();
        assert_eq!(raw.name, CREATE_FILE_TOOL);
        assert_eq!(raw.arguments, arguments);
    }

    #[test]
    fn creation_rejects_version_parameters_and_missing_contents() {
        for arguments in [
            r#"{"path":"tests/sample.rs","contents":"fixture","expected_sha256":"null"}"#,
            r#"{"path":"tests/sample.rs","contents":"fixture","expected_sha256":null}"#,
            r#"{"path":"tests/sample.rs"}"#,
        ] {
            let mut batch = ToolBatch::default();
            batch
                .push("creation-1", CREATE_FILE_TOOL, arguments)
                .unwrap();
            let ModelTurn::RejectedTools { batch } = batch.into_turn().unwrap() else {
                panic!("expected a tool rejection");
            };
            assert_eq!(
                batch.calls[0].provider_call.as_ref().unwrap().call_id,
                "creation-1"
            );
            assert!(!batch.calls[0].diagnostics.is_empty());
        }
    }
}
