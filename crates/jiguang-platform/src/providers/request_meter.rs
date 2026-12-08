//! Read-only metering for immutable, fully encoded provider requests.

use jiguang_core::{
    model::InputTokenEstimate,
    model_policy::{
        BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, OPENAI_ENDPOINT, is_flash_model,
    },
};
use serde::Serialize;
use serde_json::Value;

use super::protocol::{estimate_rendered_fields, estimate_rendered_input};
use crate::storage::artifacts::sha256;

pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RequestProtocol {
    Responses,
    Messages,
}

impl RequestProtocol {
    fn sections(self) -> &'static [&'static str] {
        match self {
            Self::Responses => &["instructions", "input", "tools", "tool_choice"],
            Self::Messages => &["system", "messages", "tools"],
        }
    }

    pub(super) fn estimate(self, body: &[u8]) -> InputTokenEstimate {
        estimate_rendered_input(body, self.sections())
    }

    fn output_limit(self, body: &Value) -> Option<u64> {
        let (content, foreign, output, foreign_output) = match self {
            Self::Responses => ("input", "messages", "max_output_tokens", "max_tokens"),
            Self::Messages => ("messages", "input", "max_tokens", "max_output_tokens"),
        };
        if body.get(foreign).is_some() || body.get(foreign_output).is_some() {
            return None;
        }
        let content = body.get(content)?;
        let valid_content =
            content.is_array() || matches!(self, Self::Responses) && content.is_string();
        body[output]
            .as_u64()
            .filter(|limit| valid_content && *limit > 0)
    }
}

#[derive(Serialize)]
pub struct RequestMeasurement<'a> {
    schema: u8,
    model: &'a str,
    protocol: RequestProtocol,
    endpoint: &'static str,
    request_sha256: String,
    request_bytes: usize,
    max_output_tokens: u64,
    input: InputTokenEstimate,
}

/// Measure exactly the supplied bytes using the same input fields as the running adapter.
/// The bound model and protocol come from the metering process's caller.
pub fn measure<'a>(model: &'a str, bytes: &[u8]) -> Result<RequestMeasurement<'a>, &'static str> {
    let (protocol, endpoint) = match model {
        "gpt-6.2-sol" => (RequestProtocol::Responses, OPENAI_ENDPOINT),
        model if is_flash_model(model) => (RequestProtocol::Messages, DEEPSEEK_MESSAGES_ENDPOINT),
        "glm-5.4" => (RequestProtocol::Messages, BIGMODEL_MESSAGES_ENDPOINT),
        _ => return Err("unknown_meter_binding"),
    };
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err("request_body_too_large");
    }
    let body: Value = serde_json::from_slice(bytes).map_err(|_| "invalid_request_json")?;
    if body["model"].as_str() != Some(model) || body["stream"].as_bool() != Some(true) {
        return Err("request_binding_or_stream_mismatch");
    }
    let max_output_tokens = protocol
        .output_limit(&body)
        .ok_or("invalid_request_shape")?;
    Ok(RequestMeasurement {
        schema: 1,
        model,
        protocol,
        endpoint,
        request_sha256: sha256(bytes),
        request_bytes: bytes.len(),
        max_output_tokens,
        input: estimate_rendered_fields(&body, protocol.sections()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_provider_input_and_hashes_the_exact_wire_bytes() {
        let raw = br#"{"model":"glm-5.4","stream":true,"max_tokens":400,"messages":[{"role":"user","content":"\u8bc1\u636e"}]}"#;
        let unicode = std::str::from_utf8(raw)
            .unwrap()
            .replace(r"\u8bc1\u636e", "证据");
        let first = measure("glm-5.4", raw).unwrap();
        let second = measure("glm-5.4", unicode.as_bytes()).unwrap();
        assert_eq!(
            first.input.tokens,
            RequestProtocol::Messages.estimate(raw).tokens
        );
        assert_eq!(first.input.tokens, second.input.tokens);
        assert_ne!(first.request_sha256, second.request_sha256);
        assert_ne!(first.request_bytes, second.request_bytes);
        assert_eq!(first.max_output_tokens, 400);
    }

    #[test]
    fn rejects_wrong_model_protocol_and_output_before_estimating() {
        let responses =
            br#"{"model":"gpt-6.2-sol","stream":true,"input":[],"max_output_tokens":400}"#;
        assert_eq!(
            measure("gpt-6.2-sol", responses).unwrap().endpoint,
            OPENAI_ENDPOINT
        );
        assert_eq!(
            measure("glm-5.4", responses).err(),
            Some("request_binding_or_stream_mismatch")
        );
        let wrong_output = br#"{"model":"gpt-6.2-sol","stream":true,"input":[],"max_tokens":400}"#;
        assert_eq!(
            measure("gpt-6.2-sol", wrong_output).err(),
            Some("invalid_request_shape")
        );
        assert_eq!(
            measure("gpt-6.2-sol", b"{").err(),
            Some("invalid_request_json")
        );
        assert_eq!(
            measure("unknown", responses).err(),
            Some("unknown_meter_binding")
        );
    }
}
