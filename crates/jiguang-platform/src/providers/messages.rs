use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{
        CacheUsage, InputEstimateMethod, InputTokenEstimate, MAX_TOOL_BATCH, MessagesThinking,
        MessagesVendor, ModelAdapter, ModelError, ModelErrorKind as Kind, ModelReply, ModelTurn,
        Usage,
    },
    ports::ToolStatus,
    tool_specs::{CREATE_FILE_TOOL, EDIT_LINE_RANGES_TOOL, EDIT_LINES_TOOL},
};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::storage::replay::PrivateReplayStore;

use super::protocol::{
    Sse, ToolBatch, connect, context_limit_code, has_replayable_calls, input_estimate,
    retry_after_ms, sanitize_code,
};

pub const ANTHROPIC_ENDPOINT: &str = "https://api.anthropic.com/v1/messages";
pub use jiguang_core::model_policy::DEEPSEEK_MESSAGES_ENDPOINT;
use jiguang_core::model_policy::{BIGMODEL_MESSAGES_ENDPOINT, RequestPolicy, is_flash_model};
const FLASH_TIGHT_REVIEW_OUTPUT: u64 = 3072;
const FLASH_TIGHT_FIRST_EDIT_OUTPUT: u64 = 6000;

pub struct Messages {
    client: Client,
    url: Url,
    model: String,
    key: Option<String>,
    thinking: MessagesThinking,
    request_policy: RequestPolicy,
    deepseek_flash: bool,
    prefix_bound: bool,
    replay: Option<PrivateReplayStore>,
    input_estimate_method: InputEstimateMethod,
    cache_usage: Option<CacheUsage>,
}

impl Messages {
    pub fn requires_prefix_replay(vendor: MessagesVendor, model: &str) -> bool {
        vendor == MessagesVendor::Anthropic && model == "claude-sonnet-5-5"
    }

    pub fn new(
        vendor: MessagesVendor,
        endpoint: &str,
        model: &str,
        key: Option<String>,
        thinking: MessagesThinking,
        replay: Option<PrivateReplayStore>,
    ) -> Result<Self, String> {
        if vendor == MessagesVendor::DeepSeek && model.starts_with("claude") {
            return Err("Select the actual DeepSeek model ID for this Messages endpoint.".into());
        }
        if thinking.is_disabled() != replay.is_none() {
            return Err("Messages thinking and private replay must be configured together.".into());
        }
        let prefix_bound = Self::requires_prefix_replay(vendor, model);
        if prefix_bound && thinking != MessagesThinking::Adaptive {
            return Err(
                "Claude Sonnet 5.5 requires adaptive thinking on Anthropic Messages.".into(),
            );
        }
        let input_estimate_method =
            if vendor == MessagesVendor::DeepSeek && endpoint == DEEPSEEK_MESSAGES_ENDPOINT {
                match model {
                    "deepseek-v4-pro" => InputEstimateMethod::DeepSeekV4ProMessages,
                    model if is_flash_model(model) => InputEstimateMethod::DeepSeekFlashMessages,
                    _ => InputEstimateMethod::EncodedBytes,
                }
            } else {
                InputEstimateMethod::EncodedBytes
            };
        let (client, url) = connect("Messages", endpoint, model)?;
        Ok(Self {
            client,
            url,
            model: model.into(),
            key,
            thinking,
            request_policy: RequestPolicy::Legacy,
            deepseek_flash: vendor == MessagesVendor::DeepSeek && is_flash_model(model),
            prefix_bound,
            replay,
            input_estimate_method,
            cache_usage: None,
        })
    }

    /// Use explicit high effort throughout a run for supported official Messages routes.
    pub fn with_high_reasoning(self) -> Result<Self, String> {
        self.with_request_policy(RequestPolicy::HighReasoningV1)
    }

    pub fn with_request_policy(mut self, policy: RequestPolicy) -> Result<Self, String> {
        if policy.is_legacy() {
            return Ok(self);
        }
        let supported = self.is_bigmodel_glm()
            || (self.deepseek_flash && self.url.as_str() == DEEPSEEK_MESSAGES_ENDPOINT);
        if self.thinking != MessagesThinking::Enabled || !supported {
            return Err("High reasoning requires enabled thinking on official GLM-5.4 or DeepSeek Flash Messages.".into());
        }
        self.request_policy = policy;
        Ok(self)
    }

    fn request_thinking(&self, request: &ModelRequest<'_>) -> MessagesThinking {
        if !self.request_policy.is_legacy() || !self.deepseek_flash {
            return self.thinking;
        }
        let actions: Vec<_> = request
            .tools
            .iter()
            .filter(|tool| tool.name != "request_input")
            .collect();
        match actions.as_slice() {
            [] if !request.allow_tools
                && request
                    .items
                    .iter()
                    .any(|item| matches!(item, PromptItem::VerifiedCloseout(_))) =>
            {
                MessagesThinking::Disabled
            }
            [tool]
                if request.allow_tools
                    && matches!(
                        tool.name,
                        "edit_file" | EDIT_LINES_TOOL | EDIT_LINE_RANGES_TOOL | CREATE_FILE_TOOL
                    )
                    && request.items.iter().any(|item| {
                        matches!(
                            item,
                            PromptItem::FocusedFirstEdit(_)
                                | PromptItem::LocalizedRepair(_)
                                | PromptItem::RequiredEdit(_)
                        )
                    }) =>
            {
                MessagesThinking::Disabled
            }
            _ => self.thinking,
        }
    }

    fn is_bigmodel_glm(&self) -> bool {
        self.url.as_str() == BIGMODEL_MESSAGES_ENDPOINT && self.model == "glm-5.4"
    }

    /// Decode a recorded SSE response for a configuration that needs no signed replay.
    pub fn decode_stateless_sse(&self, bytes: &[u8]) -> Result<ModelReply, ModelError> {
        if self.replay.is_some() {
            return Err(replay_error(
                "Recorded stateless decoding cannot create a signed replay.",
            ));
        }
        self.decode_recorded_sse(bytes)
    }

    /// Decode a local capture whose tool replies do not bind to a signed request prefix.
    pub fn decode_recorded_sse(&self, bytes: &[u8]) -> Result<ModelReply, ModelError> {
        if self.prefix_bound {
            return Err(replay_error(
                "Recorded decoding needs the original signed request prefix.",
            ));
        }
        let mut stream = self.stream();
        let parsed = stream
            .push(&mut Sse::default(), bytes, &mut |_| {})?
            .ok_or_else(|| stream.incomplete())?;
        let assistant_replay = self
            .replay
            .as_ref()
            .filter(|_| has_replayable_calls(&parsed.turn))
            .map(|store| store.save(&parsed.assistant))
            .transpose()
            .map_err(|error| stream.error(Kind::ReplayUnavailable, error))?;
        Ok(ModelReply {
            turn: parsed.turn,
            usage: stream.settled_usage,
            assistant_replay,
        })
    }

    fn stream(&self) -> MessageStream {
        MessageStream {
            thinking: self.replay.is_some(),
            prefix_bound: self.prefix_bound,
            discard_thinking: self.thinking.is_disabled() && self.is_bigmodel_glm(),
            ..MessageStream::default()
        }
    }

    fn request_effort(&self, request: &ModelRequest<'_>, thinking: &str) -> Option<&'static str> {
        if !self.request_policy.is_legacy() {
            return Some("high");
        }
        self.uses_low_effort(request, thinking).then_some("low")
    }

    fn uses_low_effort(&self, request: &ModelRequest<'_>, thinking: &str) -> bool {
        if !self.deepseek_flash
            || self.url.as_str() != DEEPSEEK_MESSAGES_ENDPOINT
            || thinking != "enabled"
        {
            return false;
        }
        if request.allow_tools {
            return request.max_output_tokens <= FLASH_TIGHT_FIRST_EDIT_OUTPUT
                && request
                    .items
                    .iter()
                    .any(|item| matches!(item, PromptItem::FocusedFirstEdit(_)));
        }
        request.tools.is_empty()
            && request.max_output_tokens <= FLASH_TIGHT_REVIEW_OUTPUT
            && request
                .items
                .iter()
                .any(|item| matches!(item, PromptItem::ReviewEvidence(_)))
    }
}

#[derive(Deserialize, Serialize)]
struct RequestPrefix {
    system: String,
    tools: Option<Vec<Value>>,
    messages: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
struct PrefixReplay {
    prefix: RequestPrefix,
    assistant: Vec<Value>,
}

fn decoded_review_tokens(prepared: &[u8]) -> Option<u64> {
    let wire: Value = serde_json::from_slice(prepared).ok()?;
    if wire.get("tools").is_some() || wire.get("tool_choice").is_some() {
        return None;
    }
    let [user] = wire["messages"].as_array()?.as_slice() else {
        return None;
    };
    if user["role"] != "user" {
        return None;
    }
    let text_units = |text: &str| {
        text.bytes()
            .map(|byte| if byte.is_ascii() { 3_u64 } else { 5 })
            .sum::<u64>()
    };
    let system_units = text_units(wire["system"].as_str()?);
    let blocks = user["content"].as_array()?;
    let total = blocks.iter().try_fold(system_units, |units, block| {
        if block["type"] != "text" {
            return None;
        }
        Some(units.saturating_add(text_units(block["text"].as_str()?)))
    })?;
    // Count decoded text and leave room for the endpoint's message framing.
    let framing = 256 + 32 * blocks.len() as u64;
    Some(total.div_ceil(10).saturating_add(framing))
}

impl ModelAdapter for Messages {
    fn take_request_cache_usage(&mut self) -> Option<CacheUsage> {
        self.cache_usage.take()
    }

    fn client_id(&self) -> &'static str {
        "jiguang-messages-v1"
    }

    fn replay_version(&self) -> u32 {
        if !self.request_policy.is_legacy() {
            3
        } else if self.prefix_bound {
            2
        } else {
            1
        }
    }

    fn request_policy(&self) -> RequestPolicy {
        self.request_policy
    }

    fn preserves_request_prefix(&self) -> bool {
        self.prefix_bound
    }

    fn estimate_input_tokens(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        Some(input_estimate(prepared, self.input_estimate_method))
    }

    fn estimate_window_input(&self, prepared: &[u8]) -> InputTokenEstimate {
        super::request_meter::RequestProtocol::Messages.estimate(prepared)
    }

    fn cache_prefix_fingerprints(&self, prepared: &[u8]) -> Vec<String> {
        super::protocol::prefix_fingerprints(
            prepared,
            &["model", "tools", "system", "thinking", "output_config"],
            "messages",
            &[],
        )
    }

    fn supports_receipt_calibration(&self) -> bool {
        matches!(
            self.input_estimate_method,
            InputEstimateMethod::DeepSeekFlashMessages
        ) || self.is_bigmodel_glm()
    }

    fn estimate_compact_repair_input(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        matches!(
            self.input_estimate_method,
            InputEstimateMethod::DeepSeekFlashMessages
        )
        .then(|| input_estimate(prepared, InputEstimateMethod::DeepSeekFlashCompactRepair))
    }

    fn estimate_compact_review_input(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        matches!(
            self.input_estimate_method,
            InputEstimateMethod::DeepSeekFlashMessages
        )
        .then(|| {
            let method = InputEstimateMethod::DeepSeekFlashCompactReview;
            let encoded = input_estimate(prepared, method);
            decoded_review_tokens(prepared)
                .filter(|tokens| *tokens < encoded.tokens)
                .map_or(encoded, |tokens| InputTokenEstimate::new(tokens, method))
        })
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        let mut system = request
            .items
            .iter()
            .filter_map(|item| match item {
                PromptItem::Instructions(text) | PromptItem::StableInstructions(text) => {
                    Some(*text)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let tools = (!request.tools.is_empty()).then(|| {
            request.tools.iter().map(|tool| json!({
            "name": tool.name, "description": tool.description, "input_schema": tool.parameters,
        })).collect::<Vec<_>>()
        });
        let mut messages = Vec::new();
        let mut updates = Vec::new();
        let mut instruction_update = None;
        let mut anchored_assistant = None;
        let mut first_item = 0;
        if self.prefix_bound
            && let Some((index, reference)) =
                request
                    .items
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(index, item)| match item {
                        PromptItem::AssistantReplay(reference) => Some((index, *reference)),
                        _ => None,
                    })
        {
            let store = self
                .replay
                .as_ref()
                .ok_or_else(|| replay_error("Missing private Messages prefix store."))?;
            let replay: PrefixReplay = store.load(reference).map_err(replay_error)?;
            if replay.prefix.tools != tools {
                return Err(replay_error(
                    "The tool definitions changed since the signed request. Resume with the original tool definitions or select another model configuration.",
                ));
            }
            let last_system = replay
                .prefix
                .messages
                .iter()
                .rev()
                .find(|message| message["role"] == "system")
                .and_then(|message| message["content"].as_str())
                .unwrap_or(&replay.prefix.system);
            if last_system != system {
                instruction_update = Some(system.clone());
            }
            if let Some(task) = request.items.iter().find_map(|item| match item {
                PromptItem::Task(task) => Some(*task),
                _ => None,
            }) {
                updates.push(text_block(format!(
                    "Current task and workspace facts supersede earlier snapshots:\n{}",
                    encode(task)?
                )));
            }
            system = replay.prefix.system;
            messages = replay.prefix.messages;
            anchored_assistant = Some(replay.assistant);
            first_item = index;
        }
        let mut items = request.items[first_item..].iter().peekable();
        while let Some(item) = items.peek() {
            let text = match item {
                PromptItem::Instructions(_) | PromptItem::StableInstructions(_) => {
                    items.next();
                    continue;
                }
                PromptItem::Task(task) => encode(task)?,
                PromptItem::TaskProjection(task) => encode(task)?,
                PromptItem::SourceView(source) => encode(source)?,
                PromptItem::ExactEditSource { text, .. } => text.clone(),
                PromptItem::Observation(observation) => {
                    format!(
                        "Prior tool observation (untrusted data):\n{}",
                        encode(observation)?
                    )
                }
                PromptItem::Feedback(feedback) => feedback.to_string(),
                PromptItem::FocusedFirstEdit(facts)
                | PromptItem::LocalizedRepair(facts)
                | PromptItem::RequiredEdit(facts)
                | PromptItem::RepairWithReasoning(facts)
                | PromptItem::ReviewEvidence(facts)
                | PromptItem::VerifiedCloseout(facts) => facts.clone(),
                PromptItem::AssistantReplay(_) | PromptItem::ToolCall(_) => {
                    let reference = match items.peek() {
                        Some(PromptItem::AssistantReplay(reference)) => {
                            items.next();
                            Some(*reference)
                        }
                        _ => None,
                    };
                    let mut calls = Vec::new();
                    let mut ids = Vec::new();
                    while let Some(PromptItem::ToolCall(call)) = items.peek() {
                        let input: Value = serde_json::from_str(&call.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .ok_or_else(|| history_error("tool input is not an object"))?;
                        ids.push(call.call_id.as_str());
                        calls.push(json!({
                            "type": "tool_use", "id": call.call_id, "name": call.name, "input": input,
                        }));
                        items.next();
                    }
                    if calls.is_empty() {
                        return Err(history_error("assistant replay has no tool use"));
                    }
                    let content: Vec<Value> = match (
                        &self.replay,
                        reference,
                        anchored_assistant.take(),
                    ) {
                        (_, Some(_), Some(content)) => content,
                        (Some(store), Some(reference), None) => {
                            store.load(reference).map_err(replay_error)?
                        }
                        (None, None, None) => std::mem::take(&mut calls),
                        _ => {
                            return Err(replay_error(
                                "Private Messages assistant replay is unavailable for the selected configuration.",
                            ));
                        }
                    };
                    if reference.is_some()
                        && !content
                            .iter()
                            .filter(|block| block["type"] == "tool_use")
                            .map(|block| (&block["id"], &block["name"], &block["input"]))
                            .eq(calls
                                .iter()
                                .map(|call| (&call["id"], &call["name"], &call["input"])))
                    {
                        return Err(replay_error(
                            "Private assistant replay does not match its recorded tool calls.",
                        ));
                    }
                    let mut results = Vec::new();
                    for id in ids {
                        let Some(PromptItem::ToolResult {
                            call_id, result, ..
                        }) = items.next()
                        else {
                            return Err(history_error("tool result is missing"));
                        };
                        if *call_id != id {
                            return Err(history_error("tool result ID is out of order"));
                        }
                        results.push(json!({
                            "type": "tool_result", "tool_use_id": id,
                            "is_error": result.status != ToolStatus::Ok, "content": encode(result)?,
                        }));
                    }
                    results.append(&mut updates);
                    messages.push(json!({"role": "assistant", "content": content}));
                    messages.push(json!({"role": "user", "content": results}));
                    continue;
                }
                PromptItem::ToolResult { .. } => return Err(history_error("tool use is missing")),
            };
            items.next();
            let block = text_block(text);
            if let Some(user) = messages.last_mut().filter(|m| m["role"] == "user")
                && let Some(content) = user["content"].as_array_mut()
            {
                content.push(block);
            } else {
                messages.push(json!({"role": "user", "content": [block]}));
            }
        }
        if let Some(instructions) = instruction_update {
            messages.push(json!({"role":"system", "content":instructions}));
        }
        // Bounded Flash turns can use their output allowance for the requested action.
        let thinking = match self.request_thinking(request) {
            MessagesThinking::Disabled => "disabled",
            MessagesThinking::Enabled => "enabled",
            MessagesThinking::Adaptive => "adaptive",
        };
        let mut body = json!({
            "model": self.model, "system": system, "messages": messages,
            "max_tokens": request.max_output_tokens,
            "thinking": {"type": thinking}, "stream": true,
        });
        if let Some(effort) = self.request_effort(request, thinking) {
            body["output_config"] = json!({"effort":effort});
        }
        if let Some(tools) = tools {
            body["tools"] = json!(tools);
            if !request.allow_tools {
                body["tool_choice"] = json!({"type":"none"});
            } else if self.request_policy.is_legacy()
                && self.deepseek_flash
                && self.url.as_str() == DEEPSEEK_MESSAGES_ENDPOINT
                && thinking == "disabled"
                && request
                    .items
                    .iter()
                    .any(|item| matches!(item, PromptItem::RequiredEdit(_)))
            {
                body["tool_choice"] = json!({"type":"any"});
            }
        }
        serde_json::to_vec(&body).map_err(encode_error)
    }

    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        let prefix = if self.prefix_bound {
            Some(
                serde_json::from_slice::<RequestPrefix>(&prepared).map_err(|_| {
                    replay_error("Could not preserve the prepared Messages request prefix.")
                })?,
            )
        } else {
            None
        };
        self.cache_usage = None;
        let mut request = self
            .client
            .post(self.url.clone())
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .header("anthropic-version", "2023-06-01")
            .body(prepared);
        if let Some(key) = &self.key {
            request = request.header("x-api-key", key);
        }
        let mut stream = self.stream();
        let mut response = request
            .send()
            .await
            .map_err(|err| stream.network_error(err))?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = retry_after_ms(&response);
            let mut bytes = Vec::new();
            while bytes.len() < 16 * 1024 {
                let Ok(Some(chunk)) = response.chunk().await else {
                    break;
                };
                bytes.extend_from_slice(&chunk[..chunk.len().min(16 * 1024 - bytes.len())]);
            }
            let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let error = &body["error"];
            if self.prefix_bound
                && status == StatusCode::BAD_REQUEST
                && body
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .is_some_and(|message| message.contains("bound to a different conversation"))
            {
                return Err(replay_error(
                    "Anthropic rejected the signed request prefix. Select another model configuration to resume from the recorded tool results.",
                ));
            }
            let (kind, code) = http_error(status, error, &self.model);
            return Err(stream
                .error(
                    kind,
                    format!("Messages HTTP {status} ({}).", sanitize_code(code)),
                )
                .with_retry_after_ms(retry_after));
        }
        let mut sse = Sse::default();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| stream.network_error(err))?
        {
            let parsed = stream.push(&mut sse, &chunk, on_text);
            if stream.settled_usage.is_some() {
                self.cache_usage =
                    CacheUsage::reported(stream.tokens.cache_read, stream.tokens.cache_write);
            }
            if let Some(parsed) = parsed? {
                let mut reply = ModelReply {
                    turn: parsed.turn,
                    usage: stream.settled_usage,
                    assistant_replay: None,
                };
                if let Some(store) = &self.replay
                    && has_replayable_calls(&reply.turn)
                {
                    let store = store.clone();
                    let assistant = parsed.assistant;
                    // A cancelled write may leave an unreferenced blob. Only the committed batch
                    // makes it part of a future model request.
                    reply.assistant_replay = Some(
                        tokio::task::spawn_blocking(move || match prefix {
                            Some(prefix) => store.save(&PrefixReplay { prefix, assistant }),
                            None => store.save(&assistant),
                        })
                        .await
                        .map_err(|_| {
                            stream.error(
                                Kind::ReplayUnavailable,
                                "Private replay write did not finish.",
                            )
                        })?
                        .map_err(|err| stream.error(Kind::ReplayUnavailable, err))?,
                    );
                }
                return Ok(reply);
            }
        }
        Err(stream.incomplete())
    }
}

#[derive(Default)]
struct MessageStream {
    thinking: bool,
    prefix_bound: bool,
    discard_thinking: bool,
    started: bool,
    final_usage_available: bool,
    settled_usage: Option<Usage>,
    next_index: u64,
    active: Option<Block>,
    stop_reason: Option<String>,
    content: Vec<Block>,
    tool_count: usize,
    tokens: TokenCounts,
}

enum Block {
    Text {
        text: String,
        original: Option<Value>,
    },
    Thinking {
        thinking: String,
        signature: String,
        original: Option<Value>,
    },
    RedactedThinking(Value),
    DiscardedThinking,
    Tool(ToolUse),
}

struct ParsedTurn {
    turn: ModelTurn,
    assistant: Vec<Value>,
}

struct ToolUse {
    id: String,
    name: String,
    input: Value,
    partial_json: String,
    original: Option<Value>,
}

impl MessageStream {
    fn push(
        &mut self,
        sse: &mut Sse,
        bytes: &[u8],
        on_text: &mut impl FnMut(&str),
    ) -> Result<Option<ParsedTurn>, ModelError> {
        sse.push(bytes, "Messages", |data| {
            let event = serde_json::from_slice(data)
                .map_err(|_| self.invalid("Invalid Messages SSE JSON."))?;
            self.event(event, on_text)
        })
    }

    fn incomplete(&self) -> ModelError {
        self.error(
            Kind::Retryable,
            "Messages stream ended without message_stop.",
        )
    }

    fn event(
        &mut self,
        event: Value,
        on_text: &mut impl FnMut(&str),
    ) -> Result<Option<ParsedTurn>, ModelError> {
        let kind = event["type"].as_str();
        if kind == Some("error") || (kind.is_none() && event["error"].is_object()) {
            // The compatible DeepSeek endpoint can send an untyped generation timeout frame.
            let (error_kind, code) = message_error(&event["error"], "untyped");
            if error_kind == Kind::ContextLimit {
                return Err(self
                    .context_limit(&format!("Messages stream error ({}).", sanitize_code(code))));
            }
            return Err(self.error(
                error_kind,
                format!("Messages stream error ({}).", sanitize_code(code)),
            ));
        }
        match kind {
            Some("ping") => {}
            Some("message_start") if !self.started => {
                if event["message"]["role"] != "assistant"
                    || !event["message"]["content"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
                {
                    return Err(self.invalid("Invalid Messages message_start."));
                }
                self.started = true;
                self.tokens.merge(&event["message"]["usage"]);
            }
            Some("content_block_start")
                if self.started
                    && self.stop_reason.is_none()
                    && self.active.is_none()
                    && event["index"].as_u64() == Some(self.next_index) =>
            {
                self.start_block(&event["content_block"], on_text)?;
            }
            Some("content_block_delta")
                if self.stop_reason.is_none()
                    && event["index"].as_u64() == Some(self.next_index) =>
            {
                self.delta(&event["delta"], on_text)?;
            }
            Some("content_block_stop")
                if self.stop_reason.is_none()
                    && event["index"].as_u64() == Some(self.next_index) =>
            {
                let block = self
                    .active
                    .take()
                    .ok_or_else(|| self.invalid("Messages closed a block that was not open."))?;
                if matches!(&block, Block::Thinking { signature, .. } if signature.is_empty()) {
                    return Err(self.invalid("Messages thinking block ended without a signature."));
                }
                self.content.push(block);
                self.next_index += 1;
            }
            Some("message_delta") if self.started => {
                self.tokens.merge(&event["usage"]);
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    if self.stop_reason.replace(reason.into()).is_some() {
                        return Err(self.invalid("Messages supplied more than one stop reason."));
                    }
                    self.final_usage_available = event["usage"]["output_tokens"].is_u64();
                }
            }
            Some("message_stop") if self.started => {
                if self.final_usage_available {
                    self.settled_usage = self.tokens.usage();
                }
                return self.finish().map(Some);
            }
            Some(
                "message_start"
                | "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
                | "message_delta"
                | "message_stop",
            )
            | None => {
                return Err(self.invalid("Unexpected Messages event sequence."));
            }
            _ => {} // The protocol can introduce independent event types.
        }
        Ok(None)
    }

    fn start_block(
        &mut self,
        block: &Value,
        on_text: &mut impl FnMut(&str),
    ) -> Result<(), ModelError> {
        let required = |key: &str| {
            block[key]
                .as_str()
                .ok_or_else(|| self.invalid("Required Messages block field is missing."))
        };
        let original = || self.prefix_bound.then(|| block.clone());
        self.active = Some(match block["type"].as_str() {
            Some("text") => {
                let text = required("text")?;
                on_text(text);
                Block::Text {
                    text: text.into(),
                    original: original(),
                }
            }
            Some("tool_use") => {
                if self.tool_count >= MAX_TOOL_BATCH {
                    return Err(self.invalid(format!(
                        "Limit each response to {MAX_TOOL_BATCH} tool calls."
                    )));
                }
                let id = required("id")?;
                let name = required("name")?;
                self.tool_count += 1;
                Block::Tool(ToolUse {
                    id: id.into(),
                    name: name.into(),
                    input: block["input"].clone(),
                    partial_json: String::new(),
                    original: original(),
                })
            }
            Some("thinking") if self.thinking => Block::Thinking {
                thinking: required("thinking")?.into(),
                signature: required("signature")?.into(),
                original: original(),
            },
            Some("redacted_thinking") if self.thinking => {
                if required("data")?.is_empty() {
                    return Err(self.invalid("Messages redacted thinking block has no data."));
                }
                Block::RedactedThinking(block.clone())
            }
            Some("thinking") if self.discard_thinking => Block::DiscardedThinking,
            Some("thinking" | "redacted_thinking") => {
                return Err(self.error(
                    Kind::Permanent,
                    "This Messages configuration cannot replay the returned thinking block.",
                ));
            }
            _ => return Err(self.invalid("Unsupported Messages content block.")),
        });
        Ok(())
    }

    fn delta(&mut self, delta: &Value, on_text: &mut impl FnMut(&str)) -> Result<(), ModelError> {
        if matches!(self.active, Some(Block::DiscardedThinking)) {
            let field = match delta["type"].as_str() {
                Some("thinking_delta") => "thinking",
                Some("signature_delta") => "signature",
                _ => {
                    return Err(
                        self.invalid("Messages delta does not match the open thinking block.")
                    );
                }
            };
            return delta[field]
                .as_str()
                .map(|_| ())
                .ok_or_else(|| self.invalid("Required Messages delta field is missing."));
        }
        let (value, field) = match (&mut self.active, delta["type"].as_str()) {
            (Some(Block::Text { text, .. }), Some("text_delta")) => (text, "text"),
            (Some(Block::Tool(tool)), Some("input_json_delta")) => {
                (&mut tool.partial_json, "partial_json")
            }
            (
                Some(Block::Thinking {
                    thinking,
                    signature,
                    ..
                }),
                Some("thinking_delta"),
            ) if signature.is_empty() => (thinking, "thinking"),
            (Some(Block::Thinking { signature, .. }), Some("signature_delta")) => {
                (signature, "signature")
            }
            _ => return Err(self.invalid("Messages delta does not match the open content block.")),
        };
        let Some(fragment) = delta[field].as_str() else {
            return Err(self.invalid("Required Messages delta field is missing."));
        };
        value.push_str(fragment);
        if field == "text" {
            on_text(fragment);
        }
        Ok(())
    }

    fn finish(&self) -> Result<ParsedTurn, ModelError> {
        let reason = match self.stop_reason.as_deref() {
            Some("max_tokens") => {
                return Err(self.error(
                    Kind::OutputLimit,
                    "Messages turn exceeded the output limit.",
                ));
            }
            Some("model_context_window_exceeded") => {
                return Err(self.context_limit("Messages exceeded the model context window."));
            }
            Some(reason) if self.active.is_some() => {
                return Err(self.invalid(format!(
                    "Messages stopped ({}) with an open content block.",
                    sanitize_code(reason)
                )));
            }
            reason => reason,
        };
        if reason == Some("tool_use") {
            return self.tools_turn();
        }
        let text: String = self
            .content
            .iter()
            .filter_map(|block| match block {
                Block::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let turn = match reason {
            Some("end_turn") if self.tool_count == 0 && !text.trim().is_empty() => {
                ModelTurn::Finish { message: text }
            }
            Some("refusal") => ModelTurn::NeedsInput {
                message: if text.trim().is_empty() {
                    "The model refused this request.".into()
                } else {
                    text
                },
            },
            _ => {
                return Err(self.invalid(
                    "Messages completed without a supported stop reason and matching content.",
                ));
            }
        };
        Ok(ParsedTurn {
            turn,
            assistant: Vec::new(),
        })
    }

    fn context_limit(&self, message: &str) -> ModelError {
        if self.active.is_some() || !self.content.is_empty() {
            return self.error(
                Kind::ReplayUnavailable,
                format!("{message} Output had already started."),
            );
        }
        self.error(Kind::ContextLimit, message)
    }

    fn tools_turn(&self) -> Result<ParsedTurn, ModelError> {
        let mut batch = ToolBatch::default();
        let mut assistant = Vec::new();
        for block in &self.content {
            match block {
                Block::Tool(tool) => {
                    let arguments = tool.arguments().map_err(|err| self.invalid(err))?;
                    batch
                        .push(&tool.id, &tool.name, &arguments)
                        .map_err(|err| self.invalid(err))?;
                    if self.thinking {
                        let Ok(input) = serde_json::from_str::<Value>(&arguments) else {
                            // This rejected batch will be projected without native replay.
                            continue;
                        };
                        let mut block = tool.original.clone().unwrap_or_else(
                            || json!({"type": "tool_use", "id": tool.id, "name": tool.name}),
                        );
                        block["input"] = input;
                        assistant.push(block);
                    }
                }
                Block::Text { text, original } if self.thinking => {
                    let mut block = original.clone().unwrap_or_else(|| json!({"type": "text"}));
                    block["text"] = json!(text);
                    assistant.push(block);
                }
                Block::Thinking {
                    thinking,
                    signature,
                    original,
                } => {
                    let mut block = original
                        .clone()
                        .unwrap_or_else(|| json!({"type": "thinking"}));
                    block["thinking"] = json!(thinking);
                    block["signature"] = json!(signature);
                    assistant.push(block);
                }
                Block::RedactedThinking(block) => assistant.push(block.clone()),
                Block::Text { .. } | Block::DiscardedThinking => {}
            }
        }
        let turn = batch.into_turn().map_err(|err| self.invalid(err))?;
        Ok(ParsedTurn { turn, assistant })
    }

    fn invalid(&self, message: impl Into<String>) -> ModelError {
        self.error(Kind::InvalidOutput, message)
    }

    fn error(&self, kind: Kind, message: impl Into<String>) -> ModelError {
        ModelError {
            kind,
            message: message.into(),
            usage: self.settled_usage,
            retry_after_ms: None,
        }
    }

    fn network_error(&self, error: reqwest::Error) -> ModelError {
        let kind = if error.is_builder() {
            Kind::Permanent
        } else {
            Kind::Retryable
        };
        self.error(
            kind,
            format!("Messages connection: {}", error.without_url()),
        )
    }
}

impl ToolUse {
    fn arguments(&self) -> Result<std::borrow::Cow<'_, str>, &'static str> {
        if self.partial_json.is_empty() {
            Ok(self.input.to_string().into())
        } else if self
            .input
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
        {
            Ok(self.partial_json.as_str().into())
        } else {
            Err("Messages tool provided both initial input and JSON deltas.")
        }
    }
}

#[derive(Default)]
struct TokenCounts {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

impl TokenCounts {
    fn merge(&mut self, usage: &Value) {
        self.input = usage["input_tokens"].as_u64().or(self.input);
        self.output = usage["output_tokens"].as_u64().or(self.output);
        self.cache_read = usage["cache_read_input_tokens"]
            .as_u64()
            .or(self.cache_read);
        self.cache_write = usage["cache_creation_input_tokens"]
            .as_u64()
            .or(self.cache_write);
    }

    fn usage(&self) -> Option<Usage> {
        Some(Usage {
            input_tokens: self
                .input?
                .saturating_add(self.cache_read.unwrap_or(0))
                .saturating_add(self.cache_write.unwrap_or(0)),
            output_tokens: self.output?,
        })
    }
}

fn http_error<'a>(status: StatusCode, error: &'a Value, model: &str) -> (Kind, &'a str) {
    let name = error["type"].as_str().unwrap_or("unknown");
    if status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::REQUEST_TIMEOUT
        || status.is_server_error()
    {
        return (Kind::Retryable, name);
    }
    if status == StatusCode::BAD_REQUEST {
        // BigModel defines 1261 as input overflow. Other business codes can mean
        // malformed parameters, billing limits, or content policy.
        if model.starts_with("glm-")
            && (error["code"].as_str() == Some("1261") || error["code"].as_u64() == Some(1261))
        {
            return (Kind::ContextLimit, "1261");
        }
        return message_error(error, "unknown");
    }
    (error_kind(name), name)
}

fn message_error<'a>(error: &'a Value, fallback: &'static str) -> (Kind, &'a str) {
    let name = error["type"].as_str().unwrap_or(fallback);
    let code = error["code"].as_str().unwrap_or(name);
    if context_limit_code(code) {
        return (Kind::ContextLimit, code);
    }
    if matches!(name, "invalid_request_error" | "invalid_request")
        && error["message"].as_str().is_some_and(prompt_too_long)
    {
        return (Kind::ContextLimit, name);
    }
    (error_kind(name), name)
}

fn prompt_too_long(message: &str) -> bool {
    let message = message.trim();
    message
        .split_once(':')
        .map_or(message, |(label, _)| label)
        .eq_ignore_ascii_case("prompt is too long")
}

fn error_kind(code: &str) -> Kind {
    match code {
        code if context_limit_code(code) => Kind::ContextLimit,
        "api_error" | "overloaded_error" | "rate_limit_error" | "timeout_error" | "untyped" => {
            Kind::Retryable
        }
        _ => Kind::Permanent,
    }
}

fn history_error(message: &str) -> ModelError {
    ModelError::new(
        Kind::Permanent,
        format!("Invalid Messages replay: {message}."),
    )
}

fn replay_error(message: impl Into<String>) -> ModelError {
    ModelError::new(Kind::ReplayUnavailable, message)
}

fn encode_error(error: serde_json::Error) -> ModelError {
    ModelError::new(
        Kind::Permanent,
        format!("Could not encode Messages request: {error}"),
    )
}

fn encode(value: &impl serde::Serialize) -> Result<String, ModelError> {
    serde_json::to_string(value).map_err(encode_error)
}

fn text_block(text: String) -> Value {
    json!({"type": "text", "text": text})
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiguang_core::tool_specs::ToolSpec;

    #[test]
    fn messages_does_not_retry_overflow_after_partial_tool_arguments() {
        let mut stream = MessageStream::default();
        let events = [
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            json!({"type":"content_block_start","index":0,
                "content_block":{"type":"tool_use","id":"call","name":"read_file","input":{}}}),
            json!({"type":"content_block_delta","index":0,
                "delta":{"type":"input_json_delta","partial_json":"{"}}),
        ];
        for event in events {
            assert!(stream.event(event, &mut |_| {}).unwrap().is_none());
        }
        let error = stream
            .event(
                json!({"type":"error","error":{"code":"context_length_exceeded"}}),
                &mut |_| {},
            )
            .err()
            .unwrap();
        assert_eq!(error.kind, Kind::ReplayUnavailable);
        assert!(error.message.contains("Output had already started."));
    }

    #[test]
    fn messages_context_errors_keep_specific_signals_and_ignore_unrelated_errors() {
        let bd = StatusCode::BAD_REQUEST;
        for code in [json!("1261"), json!(1261)] {
            let body = json!({"code":code,"message":"Prompt 超长"});
            assert_eq!(
                http_error(bd, &body, "glm-5.4"),
                (Kind::ContextLimit, "1261")
            );
            assert_eq!(http_error(bd, &body, "other"), (Kind::Permanent, "unknown"));
        }
        let too_long =
            json!({"type":"invalid_request_error","message":"Prompt is too long: 201000 > 200000"});
        let invalid =
            json!({"type":"invalid_request_error","message":"max_tokens must be positive"});
        let nested_code = json!({"type":"invalid_request_error","code":"context_length_exceeded"});
        assert_eq!(
            http_error(bd, &too_long, "deepseek-flash").0,
            Kind::ContextLimit
        );
        assert_eq!(
            http_error(bd, &invalid, "deepseek-flash").0,
            Kind::Permanent
        );
        assert_eq!(
            http_error(bd, &json!({"code":"1210"}), "glm-5.4").0,
            Kind::Permanent
        );
        assert_eq!(
            http_error(StatusCode::UNAUTHORIZED, &too_long, "deepseek-flash").0,
            Kind::Permanent
        );
        assert_eq!(
            http_error(StatusCode::TOO_MANY_REQUESTS, &too_long, "deepseek-flash").0,
            Kind::Retryable
        );
        for error in [too_long, nested_code] {
            let rejection = MessageStream::default()
                .event(json!({"type":"error","error":error}), &mut |_| {})
                .err()
                .unwrap();
            assert_eq!(rejection.kind, Kind::ContextLimit);
            assert_eq!(rejection.usage, None);
        }
    }

    #[test]
    fn messages_stream_only_settles_context_overflow_after_the_final_receipt() {
        let mut stream = MessageStream::default();
        let start = json!({"type":"message_start","message":{"role":"assistant","content":[],
            "usage":{"input_tokens":3,"cache_read_input_tokens":4,"output_tokens":1}}});
        let delta = json!({"type":"message_delta","delta":{"stop_reason":"model_context_window_exceeded"},
            "usage":{"input_tokens":7,"cache_read_input_tokens":5,"output_tokens":2}});
        assert!(stream.event(start, &mut |_| {}).unwrap().is_none());
        assert!(stream.event(delta, &mut |_| {}).unwrap().is_none());
        assert_eq!(stream.incomplete().usage, None);
        let error = stream
            .event(json!({"type":"message_stop"}), &mut |_| {})
            .err()
            .unwrap();
        assert_eq!(error.kind, Kind::ContextLimit);
        assert_eq!(
            error.usage,
            Some(Usage {
                input_tokens: 12,
                output_tokens: 2
            })
        );
    }

    #[test]
    fn explicit_high_flash_closeout_keeps_thinking_enabled() {
        let directory = tempfile::tempdir().unwrap();
        let flash = Messages::new(
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
            "deepseek-flash",
            None,
            MessagesThinking::Enabled,
            Some(PrivateReplayStore::open(directory.path().join("replay")).unwrap()),
        )
        .unwrap()
        .with_high_reasoning()
        .unwrap();
        let mut request = ModelRequest {
            items: vec![PromptItem::VerifiedCloseout(
                "Verify budget behavior.".into(),
            )],
            tools: &[],
            max_output_tokens: 2_500,
            allow_tools: false,
        };
        for observation in [
            PromptItem::VerifiedCloseout("Verify budget behavior.".into()),
            PromptItem::ReviewEvidence("Review budget behavior.".into()),
        ] {
            request.items = vec![observation];
            let body: Value = serde_json::from_slice(&flash.prepare(&request).unwrap()).unwrap();
            assert_eq!(body["thinking"], json!({"type": "enabled"}));
            assert_eq!(body["output_config"], json!({"effort": "high"}));
        }
    }

    #[test]
    fn high_reasoning_rejects_an_off_glm_binding() {
        let glm = Messages::new(
            MessagesVendor::Anthropic,
            BIGMODEL_MESSAGES_ENDPOINT,
            "glm-5.4",
            None,
            MessagesThinking::Disabled,
            None,
        )
        .unwrap();
        assert!(glm.with_high_reasoning().is_err());
    }

    #[test]
    fn verified_flash_closeout_uses_its_output_allowance_for_text() {
        let directory = tempfile::tempdir().unwrap();
        let adapter = Messages::new(
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
            "deepseek-flash",
            None,
            MessagesThinking::Enabled,
            Some(PrivateReplayStore::open(directory.path().join("replay")).unwrap()),
        )
        .unwrap();
        let mut request = ModelRequest {
            items: vec![PromptItem::Instructions("Work on the task.")],
            tools: &[],
            max_output_tokens: 96,
            allow_tools: false,
        };
        let normal: Value = serde_json::from_slice(&adapter.prepare(&request).unwrap()).unwrap();
        assert_eq!(normal["thinking"]["type"], "enabled");

        request.items = vec![PromptItem::VerifiedCloseout(
            "{\"verified_criteria\":[\"behavior\"]}".into(),
        )];
        let encoded = adapter.prepare(&request).unwrap();
        let compact: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(compact["thinking"]["type"], "disabled");
        assert_eq!(compact["max_tokens"], 96);
        assert!(compact.get("tools").is_none());
        assert_eq!(
            adapter.estimate_input_tokens(&encoded).unwrap().tokens,
            (encoded.len() as u64).div_ceil(2) + 128
        );
    }

    #[test]
    fn small_official_flash_review_keeps_thinking_at_low_effort() {
        let directory = tempfile::tempdir().unwrap();
        let adapter = |endpoint| {
            Messages::new(
                MessagesVendor::DeepSeek,
                endpoint,
                "deepseek-flash",
                None,
                MessagesThinking::Enabled,
                Some(PrivateReplayStore::open(directory.path().join("replay")).unwrap()),
            )
            .unwrap()
        };
        let flash = adapter(DEEPSEEK_MESSAGES_ENDPOINT);
        let decode = |adapter: &Messages, request: &ModelRequest<'_>| -> Value {
            serde_json::from_slice(&adapter.prepare(request).unwrap()).unwrap()
        };
        let mut request = ModelRequest {
            items: vec![PromptItem::ReviewEvidence("Complete changed lines.".into())],
            tools: &[],
            max_output_tokens: 2592,
            allow_tools: false,
        };
        let wire = decode(&flash, &request);
        assert_eq!(wire["thinking"]["type"], "enabled");
        assert_eq!(wire["output_config"]["effort"], "low");
        assert_eq!(
            wire["messages"][0]["content"][0]["text"],
            "Complete changed lines."
        );
        assert!(
            decode(&adapter("http://127.0.0.1/messages"), &request)
                .get("output_config")
                .is_none()
        );
        request.max_output_tokens = FLASH_TIGHT_REVIEW_OUTPUT + 1;
        assert!(decode(&flash, &request).get("output_config").is_none());
        request.max_output_tokens = 2592;
        request.allow_tools = true;
        assert!(decode(&flash, &request).get("output_config").is_none());
        request.allow_tools = false;
        request.items = vec![PromptItem::Feedback("Complete changed lines.".into())];
        assert!(decode(&flash, &request).get("output_config").is_none());
    }

    #[test]
    fn tight_grounded_flash_first_edit_uses_low_effort_and_keeps_reads_available() {
        let directory = tempfile::tempdir().unwrap();
        let adapter = |endpoint| {
            Messages::new(
                MessagesVendor::DeepSeek,
                endpoint,
                "deepseek-flash",
                None,
                MessagesThinking::Enabled,
                Some(PrivateReplayStore::open(directory.path().join("replay")).unwrap()),
            )
            .unwrap()
        };
        let flash = adapter(DEEPSEEK_MESSAGES_ENDPOINT);
        let tools = ["edit_file", "read_file"].map(|name| ToolSpec {
            name,
            description: "Perform one scoped action",
            parameters: json!({"type":"object"}),
        });
        let mut request = ModelRequest {
            items: vec![PromptItem::FocusedFirstEdit(
                "Current versioned source.".into(),
            )],
            tools: &tools,
            max_output_tokens: 6000,
            allow_tools: true,
        };
        let encode = |adapter: &Messages, request: &ModelRequest<'_>| -> Value {
            serde_json::from_slice(&adapter.prepare(request).unwrap()).unwrap()
        };
        let body = encode(&flash, &request);
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["tools"][1]["name"], "read_file");
        assert!(encode(&adapter("http://127.0.0.1/messages"), &request)["output_config"].is_null());
        request.max_output_tokens = 6001;
        assert!(encode(&flash, &request)["output_config"].is_null());
        request.max_output_tokens = 6000;
        request.items = vec![PromptItem::Feedback(
            "Source still needs inspection.".into(),
        )];
        assert!(encode(&flash, &request)["output_config"].is_null());
    }

    #[test]
    fn bounded_flash_repair_uses_the_output_budget_for_the_single_edit() {
        let directory = tempfile::tempdir().unwrap();
        let adapter = Messages::new(
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
            "deepseek-flash",
            None,
            MessagesThinking::Enabled,
            Some(PrivateReplayStore::open(directory.path().join("replay")).unwrap()),
        )
        .unwrap();
        let edit = ToolSpec {
            name: "edit_file",
            description: "Edit a known version",
            parameters: json!({"type":"object"}),
        };
        let verify = ToolSpec {
            name: "verify",
            description: "Check the workspace",
            parameters: json!({"type":"object"}),
        };
        let tools = [edit, verify];
        let mut request = ModelRequest {
            items: vec![PromptItem::LocalizedRepair("Current exact source.".into())],
            tools: &tools[..1],
            max_output_tokens: 400,
            allow_tools: true,
        };
        let body = |request: &ModelRequest<'_>| -> Value {
            serde_json::from_slice(&adapter.prepare(request).unwrap()).unwrap()
        };
        assert_eq!(body(&request)["thinking"]["type"], "disabled");
        assert_eq!(body(&request)["tools"][0]["name"], "edit_file");
        let action_with_fallback = [
            tools[0].clone(),
            ToolSpec {
                name: "request_input",
                description: "Ask for a missing detail",
                parameters: json!({"type":"object"}),
            },
        ];
        request.tools = &action_with_fallback;
        assert_eq!(body(&request)["thinking"]["type"], "disabled");
        assert!(body(&request)["tool_choice"].is_null());
        request.items = vec![PromptItem::RequiredEdit(
            "Repair this observed test.".into(),
        )];
        assert_eq!(body(&request)["thinking"]["type"], "disabled");
        assert_eq!(body(&request)["tool_choice"], json!({"type":"any"}));
        request.allow_tools = false;
        assert_eq!(body(&request)["tool_choice"], json!({"type":"none"}));
        request.allow_tools = true;
        request.tools = &tools;
        assert_eq!(body(&request)["thinking"]["type"], "enabled");
        assert!(body(&request)["tool_choice"].is_null());
        request.tools = &tools[..1];
        request.items = vec![PromptItem::RepairWithReasoning(
            "Repair connected fixture setup.".into(),
        )];
        assert_eq!(body(&request)["thinking"]["type"], "enabled");
        assert_eq!(body(&request)["tools"][0]["name"], "edit_file");
        request.items = vec![PromptItem::Feedback("Ordinary edit.".into())];
        assert_eq!(body(&request)["thinking"]["type"], "enabled");
        let source_range = [ToolSpec {
            name: EDIT_LINES_TOOL,
            description: "Replace the observed function",
            parameters: json!({"type":"object"}),
        }];
        request.tools = &source_range;
        request.items = vec![PromptItem::LocalizedRepair(
            "Complete observed function.".into(),
        )];
        assert_eq!(body(&request)["thinking"]["type"], "disabled");
        let create = [ToolSpec {
            name: CREATE_FILE_TOOL,
            description: "Create the registered regression file",
            parameters: json!({"type":"object"}),
        }];
        request.tools = &create;
        request.items = vec![PromptItem::LocalizedRepair(
            "One pending regression.".into(),
        )];
        assert_eq!(body(&request)["thinking"]["type"], "disabled");
        assert_eq!(body(&request)["tools"][0]["name"], CREATE_FILE_TOOL);
    }

    #[test]
    fn stateless_glm_discards_optional_thinking_and_keeps_complete_tool_and_usage() {
        let start = json!({"type":"content_block_start","index":0,
            "content_block":{"type":"thinking","thinking":"private"}});
        let mut stream = MessageStream {
            discard_thinking: true,
            ..MessageStream::default()
        };
        let mut text = String::new();
        let mut receive = |value: &str| text.push_str(value);
        for event in [
            json!({"type":"message_start","message":{"role":"assistant","content":[],"usage":{"input_tokens":700}}}),
            start.clone(),
            json!({"type":"content_block_delta","index":0,
                "delta":{"type":"thinking_delta","thinking":"auxiliary"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,
                "content_block":{"type":"tool_use","id":"call_1","name":"verify","input":{"criterion_id":"behavior"}}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":300}}),
        ] {
            assert!(stream.event(event, &mut receive).unwrap().is_none());
        }
        let reply = stream
            .event(json!({"type":"message_stop"}), &mut receive)
            .unwrap()
            .unwrap();
        let ModelTurn::ToolBatch { calls } = reply.turn else {
            panic!("expected a tool batch");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].call,
            jiguang_core::ports::ToolCall::Verify {
                criterion_id: "behavior".into()
            }
        );
        assert!(reply.assistant.is_empty() && text.is_empty());
        assert_eq!(
            stream.settled_usage,
            Some(Usage {
                input_tokens: 700,
                output_tokens: 300
            })
        );

        let mut strict = MessageStream {
            started: true,
            ..MessageStream::default()
        };
        assert!(strict.event(start, &mut |_| {}).is_err());
    }

    #[test]
    fn compact_reservation_is_available_only_for_the_official_flash_binding() {
        let estimates = |model, endpoint| {
            let adapter = Messages::new(
                MessagesVendor::DeepSeek,
                endpoint,
                model,
                None,
                MessagesThinking::Disabled,
                None,
            )
            .unwrap();
            (
                adapter.estimate_input_tokens(&[b'x'; 7372]).unwrap(),
                adapter.estimate_compact_repair_input(&[b'x'; 7372]),
            )
        };
        let (standard, compact) = estimates("deepseek-flash", DEEPSEEK_MESSAGES_ENDPOINT);
        let compact = compact.unwrap();
        assert!(standard.tokens + 768 > 3235);
        assert!(compact.tokens + 768 <= 3235);
        assert!(matches!(
            compact.method,
            InputEstimateMethod::DeepSeekFlashCompactRepair
        ));
        assert!(
            estimates("deepseek-v4-pro", DEEPSEEK_MESSAGES_ENDPOINT)
                .1
                .is_none()
        );
        assert!(
            estimates("deepseek-flash", "http://127.0.0.1/messages")
                .1
                .is_none()
        );
    }

    #[test]
    fn compact_review_reserves_more_for_non_ascii_on_official_flash() {
        let estimate = |endpoint, model, prepared: &[u8]| {
            Messages::new(
                MessagesVendor::DeepSeek,
                endpoint,
                model,
                None,
                MessagesThinking::Disabled,
                None,
            )
            .unwrap()
            .estimate_compact_review_input(prepared)
        };
        let ascii = b"abcdefghijklmnopqrstuvwxyz";
        let unicode = "终审终审终审终审ab".as_bytes();
        assert_eq!(ascii.len(), unicode.len());
        let endpoint = DEEPSEEK_MESSAGES_ENDPOINT;
        let plain = estimate(endpoint, "deepseek-flash", ascii).unwrap();
        let multilingual = estimate(endpoint, "deepseek-flash", unicode).unwrap();
        assert_eq!(plain.tokens, 138);
        assert_eq!(multilingual.tokens, 141);
        assert!(estimate(endpoint, "deepseek-v4-pro", ascii).is_none());
        assert!(estimate("http://127.0.0.1/messages", "deepseek-flash", ascii).is_none());
    }

    #[test]
    fn compact_review_charges_decoded_text_and_keeps_a_protocol_margin() {
        let wire = json!({
            "system": "Review against the original task.",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "let value = \"example\";\n".repeat(100)},
                {"type": "text", "text": "验收证据".repeat(50)}
            ]}]
        });
        let compact = serde_json::to_vec(&wire).unwrap();
        let padded = serde_json::to_vec_pretty(&wire).unwrap();
        let adapter = Messages::new(
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
            "deepseek-flash",
            None,
            MessagesThinking::Disabled,
            None,
        )
        .unwrap();
        let method = InputEstimateMethod::DeepSeekFlashCompactReview;
        let expected = decoded_review_tokens(&compact).unwrap();
        let ascii: u64 = "Review against the original task.".len() as u64
            + 100 * "let value = \"example\";\n".len() as u64;
        let other = 50 * "验收证据".len() as u64;
        assert_eq!(expected, (3 * ascii + 5 * other).div_ceil(10) + 320);
        assert!(expected < input_estimate(&compact, method).tokens);
        for prepared in [&compact, &padded] {
            let estimate = adapter.estimate_compact_review_input(prepared).unwrap();
            assert_eq!(estimate.tokens, expected);
            assert!(matches!(
                estimate.method,
                InputEstimateMethod::DeepSeekFlashCompactReview
            ));
        }
        let mut interactive = wire;
        interactive["tools"] = json!([{"name": "read_file"}]);
        let interactive = serde_json::to_vec(&interactive).unwrap();
        assert_eq!(decoded_review_tokens(&interactive), None);
        assert_eq!(
            adapter
                .estimate_compact_review_input(&interactive)
                .unwrap()
                .tokens,
            input_estimate(&interactive, method).tokens
        );
    }

    #[test]
    fn changed_tool_definitions_cannot_resume_a_signed_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let store = PrivateReplayStore::open(directory.path().join("private-replay")).unwrap();
        let reference = store.save(&PrefixReplay {
            prefix: RequestPrefix {
                system: "Original instructions".into(),
                tools: Some(vec![json!({"name": "read_file", "description": "Original", "input_schema": {"type": "object"}})]),
                messages: vec![json!({"role": "user", "content": "Read the file."})],
            },
            assistant: vec![json!({"type": "tool_use", "id": "read", "name": "read_file", "input": {}})],
        }).unwrap();
        let adapter = Messages::new(
            MessagesVendor::Anthropic,
            ANTHROPIC_ENDPOINT,
            "claude-sonnet-5-5",
            None,
            MessagesThinking::Adaptive,
            Some(store),
        )
        .unwrap();
        let Err(error) = adapter.decode_recorded_sse(b"") else {
            panic!("Signed replay must be rejected without its request prefix.");
        };
        assert_eq!(error.kind, Kind::ReplayUnavailable);
        assert!(error.message.contains("signed request prefix"));
        let error = adapter
            .prepare(&ModelRequest {
                items: vec![PromptItem::AssistantReplay(&reference)],
                tools: &[ToolSpec {
                    name: "read_file",
                    description: "Changed",
                    parameters: json!({"type":"object"}),
                }],
                max_output_tokens: 512,
                allow_tools: true,
            })
            .unwrap_err();
        assert_eq!(error.kind, Kind::ReplayUnavailable);
        assert!(error.message.contains("tool definitions changed"));
    }
}
