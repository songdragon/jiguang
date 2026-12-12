//! Model request capacity and task-scoped accounting.

use serde::{Deserialize, Serialize};

use crate::{
    event::Ledger,
    model::{ModelBinding, TokenReservation, Usage},
    model_policy::RequestPolicy,
};

use super::MIN_MODEL_REQUEST_TOKENS;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfiguredModelLimits {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_bytes: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub output_tokens: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub run_tokens: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Budget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_policy: Option<crate::model_policy::ModelContextPolicy>,
    /// A cap inherited from a run without a task token budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub per_run_token_limit: bool,
    /// Absent for older records. Their persisted values may be explicit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_model_limits: Option<ConfiguredModelLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_token_limits: Option<TaskTokenLimits>,
    pub steps: u64,
    pub tools: u64,
    pub tokens: u64,
    pub seconds: u64,
    pub request_seconds: u64,
    pub input_bytes: usize,
    pub output_tokens: u64,
}

/// Optional cumulative input and output limits set by the caller.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TaskTokenLimits {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_margin_bps: Option<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct DirectionalRoom {
    pub(super) input: u64,
    pub(super) output: u64,
    pub(super) input_margin_bps: Option<u32>,
}

impl DirectionalRoom {
    pub(super) fn bound_input(
        self,
        estimate: crate::model::InputTokenEstimate,
    ) -> crate::model::InputTokenEstimate {
        let Some(bps) = self.input_margin_bps else {
            return estimate;
        };
        let base = estimate.tokens.saturating_sub(estimate.uncertainty_tokens);
        let margin = base.saturating_mul(u64::from(bps)).div_ceil(10_000);
        let uncertainty_tokens = estimate.uncertainty_tokens.max(margin);
        crate::model::InputTokenEstimate {
            tokens: base.saturating_add(uncertainty_tokens),
            uncertainty_tokens,
            ..estimate
        }
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            model_policy: None,
            per_run_token_limit: false,
            configured_model_limits: None,
            task_tokens: None,
            task_token_limits: None,
            steps: 30,
            tools: 24,
            tokens: 200_000,
            seconds: 600,
            request_seconds: 90,
            input_bytes: 96_000,
            output_tokens: 8_192,
        }
    }
}

impl Budget {
    pub fn for_model(binding: &ModelBinding) -> Self {
        if matches!(binding, ModelBinding::Fake { .. }) {
            return Self {
                configured_model_limits: Some(ConfiguredModelLimits::default()),
                ..Self::default()
            };
        }
        let model_policy = crate::model_policy::ModelContextPolicy::resolve(binding);
        let output_tokens = model_policy
            .window
            .and_then(|window| window.output_tokens)
            .unwrap_or_else(|| Self::default().output_tokens);
        Self {
            model_policy: Some(model_policy),
            configured_model_limits: Some(ConfiguredModelLimits::default()),
            output_tokens,
            steps: u64::MAX,
            tools: u64::MAX,
            seconds: 14_400,
            request_seconds: 600,
            input_bytes: 16 * 1024 * 1024,
            ..Self::default()
        }
    }

    /// Promote the registered coding default at a normal entry point.
    /// Historical fixtures and implicit resume keep their recorded policy.
    pub fn with_coding_requests(mut self, binding: &ModelBinding) -> Self {
        if let Some(context) = &mut self.model_policy {
            context.request = RequestPolicy::for_coding(binding);
            if !context.request.is_legacy() && context.window.is_none() {
                let resolved = crate::model_policy::ModelContextPolicy::resolve(binding);
                self.output_tokens = resolved
                    .window
                    .and_then(|window| window.output_tokens)
                    .filter(|_| {
                        self.configured_model_limits
                            .as_ref()
                            .is_some_and(|limits| !limits.output_tokens)
                    })
                    .unwrap_or(self.output_tokens);
                context.window = resolved.window;
            }
        }
        self
    }

    pub fn request_policy(&self) -> RequestPolicy {
        self.model_policy
            .as_ref()
            .map_or(RequestPolicy::Legacy, |policy| policy.request)
    }

    /// Reselect context capabilities while preserving explicit or unattributed limits.
    pub fn rebind_model(mut self, previous: &ModelBinding, binding: &ModelBinding) -> Self {
        if previous.same_context_target(binding) {
            return self;
        }
        let previous_defaults = Self::for_model(previous);
        let next_defaults = Self::for_model(binding);
        if self.model_policy.is_none() {
            self.per_run_token_limit = self
                .configured_model_limits
                .as_ref()
                .is_none_or(|limits| limits.run_tokens)
                || self.tokens != previous_defaults.tokens;
        }
        if let Some(limits) = &self.configured_model_limits {
            if !limits.input_bytes && self.input_bytes == previous_defaults.input_bytes {
                self.input_bytes = next_defaults.input_bytes;
            }
            if !limits.output_tokens && self.output_tokens == previous_defaults.output_tokens {
                self.output_tokens = next_defaults.output_tokens;
            }
        }
        self.model_policy = next_defaults.model_policy.or_else(|| {
            self.model_policy
                .as_ref()
                .map(|_| crate::model_policy::ModelContextPolicy::resolve(binding))
        });
        self
    }

    pub(super) fn window(&self) -> Option<crate::model_policy::ModelWindow> {
        self.model_policy.as_ref().and_then(|policy| policy.window)
    }

    pub(super) fn uses_window_history(&self) -> bool {
        self.model_policy.as_ref().is_some_and(|policy| {
            policy.window.is_some()
                || policy.selection == crate::model_policy::PolicyMatch::NearestCompatible
        })
    }

    /// Whether token limits and usage are shared by all runs of the task.
    pub fn uses_task_token_budget(&self) -> bool {
        self.model_policy.is_some() && !self.per_run_token_limit
    }

    pub(super) fn token_limit(&self) -> u64 {
        if self.uses_task_token_budget() {
            self.task_tokens.unwrap_or(u64::MAX)
        } else {
            self.tokens
        }
    }

    pub(super) fn consumed(&self, ledger: &Ledger) -> u64 {
        if self.uses_task_token_budget() {
            ledger.task_accounted_tokens()
        } else {
            ledger.accounted_tokens()
        }
    }

    pub(super) fn remaining(&self, ledger: &Ledger) -> u64 {
        self.token_limit().saturating_sub(self.consumed(ledger))
    }

    pub(super) fn directional_room(&self, ledger: &Ledger) -> Option<DirectionalRoom> {
        let limits = self.task_token_limits?;
        let usage = ledger.task_directional_usage();
        Some(DirectionalRoom {
            input: limits.input_tokens.saturating_sub(usage.input_tokens),
            output: limits.output_tokens.saturating_sub(usage.output_tokens),
            input_margin_bps: limits.input_margin_bps,
        })
    }

    pub(super) fn usage_overrun(&self, ledger: &Ledger, usage: Option<Usage>) -> Option<String> {
        let held = ledger
            .pending_token_reservation()
            .map_or(0, TokenReservation::total);
        let settled = self.consumed(ledger).saturating_sub(held);
        let total = settled.saturating_add(usage.map_or(held, Usage::total));
        if total > self.token_limit() {
            return Some(format!(
                "Reported usage exceeded the token budget by {}.",
                total - self.token_limit()
            ));
        }
        let limits = self.task_token_limits?;
        let (used, usage) = usage.map_or_else(
            || (ledger.task_directional_usage(), Usage::default()),
            |usage| (ledger.settled_directional_usage(), usage),
        );
        if used.input_tokens.saturating_add(usage.input_tokens) > limits.input_tokens {
            return Some("Reported input exceeded the cumulative task input token limit.".into());
        }
        (used.output_tokens.saturating_add(usage.output_tokens) > limits.output_tokens)
            .then(|| "Reported output exceeded the cumulative task output token limit.".into())
    }

    /// A new Run can renew per-Run limits but cannot replenish a task token cap.
    pub fn task_token_budget_exhausted(&self, ledger: &Ledger) -> bool {
        self.uses_task_token_budget()
            && self.task_tokens.is_some()
            && self.remaining(ledger) < MIN_MODEL_REQUEST_TOKENS
    }

    pub(super) fn initial_output(&self) -> u64 {
        let preferred = if !self.request_policy().is_legacy() {
            RequestPolicy::HIGH_OUTPUT
        } else if self.model_policy.is_some() {
            16_384
        } else {
            u64::MAX
        };
        self.max_output().min(preferred)
    }

    pub(super) fn max_output(&self) -> u64 {
        self.output_tokens.min(
            self.window()
                .and_then(|window| window.output_tokens)
                .unwrap_or(u64::MAX),
        )
    }
}
