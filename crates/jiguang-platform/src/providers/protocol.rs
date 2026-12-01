use std::{collections::HashSet, time::SystemTime};

use jiguang_core::{
    model::{
        InputEstimateMethod, InputTokenEstimate, MAX_TOOL_BATCH, ModelError,
        ModelErrorKind as Kind, ModelTurn, ProviderCall, ToolRequest,
    },
    ports::ToolCall,
};
use reqwest::{Client, Response, StatusCode, Url, header::RETRY_AFTER};
use serde_json::Value;

const STREAM_LIMIT: usize = 8 * 1024 * 1024;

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
        InputEstimateMethod::EncodedBytes => bytes,
        // Observed Messages workloads used at most 0.322 tokens per encoded byte.
        InputEstimateMethod::DeepSeekV4ProMessages | InputEstimateMethod::DeepSeekFlashMessages => {
            bytes.div_ceil(2)
        }
    };
    InputTokenEstimate {
        tokens: tokens.saturating_add(128),
        method,
    }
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

#[derive(Default)]
pub(super) struct ToolBatch {
    calls: Vec<ToolRequest>,
    seen_ids: HashSet<String>,
    user_input: Option<String>,
}

impl ToolBatch {
    pub(super) fn push(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &str,
    ) -> Result<(), String> {
        if call_id.trim().is_empty() {
            return Err("Expected a complete function call with a call ID.".into());
        }
        if !self.seen_ids.insert(call_id.into()) {
            return Err("Tool batch contains a duplicate call ID.".into());
        }
        if self.seen_ids.len() > MAX_TOOL_BATCH {
            return Err(format!(
                "Limit each response to {MAX_TOOL_BATCH} tool calls."
            ));
        }
        let mut args = serde_json::from_str::<Value>(arguments)
            .map_err(|_| "Function arguments contain invalid JSON.")?;
        let fields = args
            .as_object_mut()
            .ok_or("Function arguments must be an object.")?;
        if name == "request_input" {
            let message = fields
                .get("message")
                .and_then(Value::as_str)
                .filter(|message| fields.len() == 1 && !message.trim().is_empty())
                .ok_or("request_input requires only a nonempty message.")?;
            if self.user_input.replace(message.into()).is_some() {
                return Err("Request user input in a separate response.".into());
            }
            return Ok(());
        }
        if fields
            .insert("tool".into(), Value::String(name.into()))
            .is_some()
        {
            return Err("Function arguments contain a reserved field.".into());
        }
        let call: ToolCall = serde_json::from_value(args).map_err(|_| {
            match name {
                "apply_patch" => "Invalid parameters for apply_patch. Supply an edits array. Each object has exactly four string fields: path, expected_sha256, old, and new.".into(),
                "edit_file" => "Invalid parameters for edit_file. Supply path, integer version_id, and an edits array of old/new string pairs.".into(),
                _ => format!("Invalid parameters for {}.", sanitize_code(name)),
            }
        })?;
        self.calls.push(ToolRequest {
            call,
            provider_call: Some(ProviderCall {
                call_id: call_id.into(),
                name: name.into(),
                arguments: arguments.into(),
            }),
        });
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.seen_ids.is_empty()
    }

    pub(super) fn into_turn(self) -> Result<ModelTurn, String> {
        match self.user_input {
            Some(message) if self.calls.is_empty() => Ok(ModelTurn::NeedsInput { message }),
            Some(_) => Err("Request user input in a separate response.".into()),
            None if self.calls.is_empty() => {
                Err("Completed response returned no tool calls.".into())
            }
            None => Ok(ModelTurn::ToolBatch { calls: self.calls }),
        }
    }
}

pub(super) fn sanitize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(80)
        .collect()
}
