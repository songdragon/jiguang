use jiguang_core::{
    context::ModelRequest,
    model::{CacheUsage, InputTokenEstimate, ModelAdapter, ModelError, ModelErrorKind, ModelReply},
    model_policy::RequestPolicy,
    tool_specs::ToolSpec,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
};

#[derive(Deserialize)]
struct BridgeReply {
    turn: Option<jiguang_core::model::ModelTurn>,
    #[serde(alias = "messages_sse")]
    sse: Option<String>,
    usage: Option<jiguang_core::model::Usage>,
    assistant_replay: Option<jiguang_core::model::ReplayRef>,
    cache_usage: Option<CacheUsage>,
    error: Option<ModelError>,
}

type DecodeSse<A> = fn(&A, &[u8]) -> Result<ModelReply, ModelError>;

pub(crate) fn emit(value: &Value) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)?;
    writeln!(stdout)?;
    stdout.flush()
}

pub(crate) struct Bridge<'a, A> {
    adapter: A,
    replay_path: &'a Path,
    cache_usage: Option<CacheUsage>,
    decode_sse: Option<DecodeSse<A>>,
}

impl<'a, A> Bridge<'a, A> {
    pub(crate) fn new(adapter: A, replay_path: &'a Path, decode_sse: Option<DecodeSse<A>>) -> Self {
        Self {
            adapter,
            replay_path,
            cache_usage: None,
            decode_sse,
        }
    }
}

impl<A: ModelAdapter> ModelAdapter for Bridge<'_, A> {
    fn client_id(&self) -> &'static str {
        self.adapter.client_id()
    }

    fn replay_version(&self) -> u32 {
        self.adapter.replay_version()
    }

    fn request_policy(&self) -> RequestPolicy {
        self.adapter.request_policy()
    }

    fn preserves_request_prefix(&self) -> bool {
        self.adapter.preserves_request_prefix()
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.adapter.prepare(request)
    }

    fn with_stable_tool_catalog(&self, body: &[u8], catalog: &[ToolSpec]) -> Option<Vec<u8>> {
        self.adapter.with_stable_tool_catalog(body, catalog)
    }

    fn estimate_input_tokens(&self, body: &[u8]) -> Option<InputTokenEstimate> {
        self.adapter.estimate_input_tokens(body)
    }

    fn estimate_window_input(&self, body: &[u8]) -> InputTokenEstimate {
        self.adapter.estimate_window_input(body)
    }

    fn cache_prefix_fingerprints(&self, body: &[u8]) -> Vec<String> {
        self.adapter.cache_prefix_fingerprints(body)
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.adapter.supports_receipt_calibration()
    }

    fn estimate_compact_repair_input(&self, body: &[u8]) -> Option<InputTokenEstimate> {
        self.adapter.estimate_compact_repair_input(body)
    }

    fn estimate_compact_review_input(&self, body: &[u8]) -> Option<InputTokenEstimate> {
        self.adapter.estimate_compact_review_input(body)
    }

    fn take_request_cache_usage(&mut self) -> Option<CacheUsage> {
        self.cache_usage.take()
    }

    async fn next_turn(
        &mut self,
        body: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        let bridge_error = |error: &dyn std::fmt::Display| {
            ModelError::new(
                ModelErrorKind::Permanent,
                format!("Evaluation bridge: {error}"),
            )
        };
        let prepared = std::str::from_utf8(&body).map_err(|e| bridge_error(&e))?;
        let estimate = self.adapter.estimate_window_input(&body).tokens;
        emit(
            &json!({"request": prepared, "estimated_input":estimate, "replay_path":self.replay_path,
            "request_policy": self.request_policy()}),
        )
        .map_err(|e| bridge_error(&e))?;
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|e| bridge_error(&e))?;
        let reply: BridgeReply = serde_json::from_str(&line).map_err(|e| bridge_error(&e))?;
        self.cache_usage = reply.cache_usage;
        if let Some(error) = reply.error {
            return Err(error);
        }
        if let Some(bytes) = reply.sse {
            let decode = self
                .decode_sse
                .ok_or_else(|| bridge_error(&"missing SSE decoder"))?;
            // The transport already reserved and settled this receipt from the wire.
            return decode(&self.adapter, bytes.as_bytes())
                .map(|decoded| ModelReply {
                    usage: reply.usage,
                    ..decoded
                })
                .map_err(|error| ModelError {
                    usage: reply.usage,
                    ..error
                });
        }
        let turn = reply
            .turn
            .ok_or_else(|| bridge_error(&"missing normalized turn"))?;
        Ok(ModelReply {
            turn,
            usage: reply.usage,
            assistant_replay: reply.assistant_replay,
        })
    }
}
