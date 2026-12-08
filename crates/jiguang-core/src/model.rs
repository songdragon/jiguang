use serde::{Deserialize, Serialize};

use crate::{
    context::ModelRequest, ports::ToolCall, profile::ProfileId, tool_specs::ToolSpec,
    tool_validation::RejectedToolBatch,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum ModelBinding {
    Responses {
        model: String,
        endpoint: String,
        api_key_env: Option<String>,
    },
    #[serde(rename = "deepseek")]
    DeepSeek {
        model: String,
        endpoint: String,
        api_key_env: Option<String>,
    },
    Messages {
        vendor: MessagesVendor,
        model: String,
        endpoint: String,
        api_key_env: Option<String>,
        #[serde(default, skip_serializing_if = "MessagesThinking::is_disabled")]
        thinking: MessagesThinking,
    },
    Fake {
        script: String,
    },
}

impl ModelBinding {
    /// Compare the connection attributes that determine a model's context limits.
    /// Replay compatibility still uses the full binding.
    pub(crate) fn same_context_target(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Responses {
                    model, endpoint, ..
                },
                Self::Responses {
                    model: next_model,
                    endpoint: next_endpoint,
                    ..
                },
            )
            | (
                Self::DeepSeek {
                    model, endpoint, ..
                },
                Self::DeepSeek {
                    model: next_model,
                    endpoint: next_endpoint,
                    ..
                },
            ) => model == next_model && endpoint == next_endpoint,
            (
                Self::Messages {
                    vendor,
                    model,
                    endpoint,
                    ..
                },
                Self::Messages {
                    vendor: next_vendor,
                    model: next_model,
                    endpoint: next_endpoint,
                    ..
                },
            ) => vendor == next_vendor && model == next_model && endpoint == next_endpoint,
            (Self::Fake { .. }, Self::Fake { .. }) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagesVendor {
    Anthropic,
    #[serde(rename = "deepseek")]
    DeepSeek,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagesThinking {
    #[default]
    Disabled,
    Enabled,
    Adaptive,
}

/// The size and composition of an eligible metered request, without its contents.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct InputSample {
    pub(crate) bytes: u64,
    pub(crate) non_ascii_bytes: u64,
    pub(crate) scoped_edit: bool,
}

impl MessagesThinking {
    pub fn is_disabled(&self) -> bool {
        *self == Self::Disabled
    }
}

/// An opaque reference to assistant content kept in the adapter's private storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReplayRef(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCall {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallReplay {
    pub binding: ModelBinding,
    pub version: u32,
    #[serde(default)]
    pub profile: ProfileId,
    #[serde(default)]
    pub client: Option<String>,
    pub call: ProviderCall,
}

#[derive(Clone, Copy)]
pub(crate) struct ReplayScope<'a> {
    pub binding: &'a ModelBinding,
    pub version: u32,
    pub profile: ProfileId,
    pub client: &'a str,
}

impl CallReplay {
    pub(crate) fn matches(&self, scope: ReplayScope<'_>) -> bool {
        let legacy_client = match self.binding {
            ModelBinding::Responses { .. } | ModelBinding::DeepSeek { .. } => {
                "jiguang-responses-v1"
            }
            ModelBinding::Messages { .. } => "jiguang-messages-v1",
            ModelBinding::Fake { .. } => "jiguang-fake-v1",
        };
        self.binding == *scope.binding
            && self.version == scope.version
            && self.profile == scope.profile
            && self.client.as_deref().unwrap_or(legacy_client) == scope.client
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRequest {
    pub call: ToolCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_call: Option<ProviderCall>,
}

pub const MAX_TOOL_BATCH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelTurn {
    Tool(ToolRequest),
    ToolBatch {
        calls: Vec<ToolRequest>,
    },
    RejectedTools {
        batch: RejectedToolBatch,
    },
    Finish {
        message: String,
    },
    NeedsInput {
        message: String,
    },
    RepairRegression {
        criterion_id: String,
        message: String,
    },
}

impl ModelTurn {
    pub fn tool(call: ToolCall) -> Self {
        Self::Tool(ToolRequest {
            call,
            provider_call: None,
        })
    }

    pub(crate) fn tool_requests(&self) -> Option<&[ToolRequest]> {
        match self {
            Self::Tool(call) => Some(std::slice::from_ref(call)),
            Self::ToolBatch { calls } => Some(calls),
            _ => None,
        }
    }

    pub(crate) fn tool_requests_mut(&mut self) -> Option<&mut [ToolRequest]> {
        match self {
            Self::Tool(call) => Some(std::slice::from_mut(call)),
            Self::ToolBatch { calls } => Some(calls),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheUsage {
    pub read_tokens: Option<u64>,
    pub written_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachePrefixTrace {
    pub fingerprint: String,
    pub shared_blocks: Option<usize>,
    pub first_changed_block: Option<usize>,
}

impl CachePrefixTrace {
    pub(crate) fn shared_prefix(previous: &[String], next: &[String]) -> usize {
        previous
            .iter()
            .zip(next)
            .take_while(|(old, new)| old == new)
            .count()
    }

    pub(crate) fn compare(previous: &mut Vec<String>, next: Vec<String>) -> Option<Self> {
        let fingerprint = next.last()?.clone();
        let shared = Self::shared_prefix(previous, &next);
        let first_changed = (!previous.is_empty() && shared < previous.len()).then_some(shared);
        let shared_blocks = (!previous.is_empty()).then_some(shared);
        *previous = next;
        Some(Self {
            fingerprint,
            shared_blocks,
            first_changed_block: first_changed,
        })
    }
}

impl CacheUsage {
    pub fn reported(read_tokens: Option<u64>, written_tokens: Option<u64>) -> Option<Self> {
        (read_tokens.is_some() || written_tokens.is_some()).then_some(Self {
            read_tokens,
            written_tokens,
        })
    }
}

impl Usage {
    pub fn total(self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelErrorKind {
    Retryable,
    InvalidOutput,
    OutputLimit,
    ContextLimit,
    Permanent,
    ReplayUnavailable,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelError {
    pub kind: ModelErrorKind,
    pub message: String,
    pub usage: Option<Usage>,
    /// Minimum wait requested by the provider before retrying, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

impl ModelError {
    pub fn new(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            usage: None,
            retry_after_ms: None,
        }
    }

    pub fn with_retry_after_ms(mut self, retry_after_ms: Option<u64>) -> Self {
        self.retry_after_ms = retry_after_ms;
        self
    }

    pub(crate) fn hit_output_limit(&self) -> bool {
        self.kind == ModelErrorKind::OutputLimit
            || (self.kind == ModelErrorKind::InvalidOutput
                && matches!(
                    self.message.as_str(),
                    "Messages turn exceeded the output limit."
                        | "Responses turn incomplete (max_output_tokens)."
                ))
    }
}

pub struct ModelReply {
    pub turn: ModelTurn,
    pub usage: Option<Usage>,
    pub assistant_replay: Option<ReplayRef>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct InputTokenEstimate {
    pub tokens: u64,
    pub method: InputEstimateMethod,
    /// Portion of the estimate already allowed for uncertainty in the input count.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub uncertainty_tokens: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl InputTokenEstimate {
    pub fn new(tokens: u64, method: InputEstimateMethod) -> Self {
        Self {
            tokens,
            method,
            uncertainty_tokens: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputEstimateMethod {
    EncodedBytes,
    ReceiptCalibrated,
    RenderedInput,
    DeepSeekV4ProMessages,
    DeepSeekFlashMessages,
    DeepSeekFlashCompactRepair,
    DeepSeekFlashCompactReview,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TokenReservation {
    pub input: InputTokenEstimate,
    pub output_tokens: u64,
}

impl TokenReservation {
    pub(crate) fn total(self) -> u64 {
        self.input.tokens.saturating_add(self.output_tokens)
    }
}

#[allow(async_fn_in_trait)]
pub trait ModelAdapter {
    fn take_request_cache_usage(&mut self) -> Option<CacheUsage> {
        None
    }

    fn client_id(&self) -> &'static str {
        "custom"
    }

    /// Bump when the stored call form can no longer be replayed unchanged.
    fn replay_version(&self) -> u32 {
        1
    }

    /// An existing private replay reference anchors an immutable request prefix.
    fn preserves_request_prefix(&self) -> bool {
        false
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError>;

    /// Whether admission must keep the planned space for both reasoning and the answer.
    fn request_policy(&self) -> crate::model_policy::RequestPolicy {
        crate::model_policy::RequestPolicy::Legacy
    }

    /// Optionally retain a stable wire catalog using a provider-enforced allow-list.
    /// Every originally callable tool and its schema must remain identical.
    fn with_stable_tool_catalog(&self, _prepared: &[u8], _catalog: &[ToolSpec]) -> Option<Vec<u8>> {
        None
    }

    /// Estimate input tokens from the exact prepared request. Offline scripts need no reservation.
    fn estimate_input_tokens(&self, _prepared: &[u8]) -> Option<InputTokenEstimate> {
        None
    }

    /// Estimate the rendered request without treating transport fields as prompt content.
    fn estimate_window_input(&self, prepared: &[u8]) -> InputTokenEstimate {
        self.estimate_input_tokens(prepared).unwrap_or_else(|| {
            InputTokenEstimate::new(prepared.len() as u64, InputEstimateMethod::EncodedBytes)
        })
    }

    /// Diagnostic fingerprints of rendered prefix boundaries. Cache hits come from provider usage.
    fn cache_prefix_fingerprints(&self, _prepared: &[u8]) -> Vec<String> {
        Vec::new()
    }

    /// Opt in when ordinary request receipts reliably include total input usage.
    fn supports_receipt_calibration(&self) -> bool {
        false
    }

    /// Optional calibration for a compact repair that retains an observed edit target.
    fn estimate_compact_repair_input(&self, _prepared: &[u8]) -> Option<InputTokenEstimate> {
        None
    }

    /// Optional input estimate for a read-only review with all changed lines retained.
    fn estimate_compact_review_input(&self, _prepared: &[u8]) -> Option<InputTokenEstimate> {
        None
    }

    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError>;
}
