use serde::{Deserialize, Serialize};

use crate::{context::Context, ports::ToolCall};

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
    Fake {
        script: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelTurn {
    Tool { call: ToolCall },
    Finish { message: String },
    NeedsInput { message: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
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
    ContextLimit,
    Permanent,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelError {
    pub kind: ModelErrorKind,
    pub message: String,
    pub usage: Option<Usage>,
}

impl ModelError {
    pub fn new(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            usage: None,
        }
    }
}

pub struct ModelReply {
    pub turn: ModelTurn,
    pub usage: Option<Usage>,
}

#[allow(async_fn_in_trait)]
pub trait ModelAdapter {
    fn request_size(
        &self,
        context: &Context<'_>,
        max_output_tokens: u64,
    ) -> Result<usize, ModelError>;

    async fn next_turn(
        &mut self,
        context: &Context<'_>,
        max_output_tokens: u64,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError>;
}
