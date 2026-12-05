//! Versioned context behavior and endpoint-specific window declarations.
use serde::{Deserialize, Serialize};

use crate::model::{MessagesVendor, ModelBinding};

pub const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1/responses";
pub const DEEPSEEK_MESSAGES_ENDPOINT: &str = "https://api.deepseek.com/anthropic/v1/messages";
pub const BIGMODEL_MESSAGES_ENDPOINT: &str = "https://open.bigmodel.cn/api/anthropic/v1/messages";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStrategy {
    ProtocolDefaultV1,
    OpenAiSolV1,
    DeepSeekFlashV1,
    BigModelGlmV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyMatch {
    Exact,
    DocumentedAlias,
    NearestCompatible,
    ProtocolDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WindowSource {
    OfficialResponses,
    DeepSeekModelCatalog,
    BigModelModelDeclaration,
    ConnectionOverride,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelWindow {
    pub context_tokens: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    source: WindowSource,
}

impl ModelWindow {
    pub(crate) fn output_room(self, input: u64) -> u64 {
        if self.input_tokens.is_some_and(|max| input > max) {
            return 0;
        }
        // Allow for framing and estimate error while retaining almost the full window.
        let margin = (self.context_tokens / 100).min(8_192);
        self.context_tokens
            .saturating_sub(input)
            .saturating_sub(margin)
            .min(self.output_tokens.unwrap_or(u64::MAX))
    }

    pub(crate) fn described_limit(self) -> String {
        self.input_tokens.map_or_else(
            || format!("{} context tokens", self.context_tokens),
            |input| format!("{} context tokens, {input} max input", self.context_tokens),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelContextPolicy {
    pub strategy: ContextStrategy,
    pub selection: PolicyMatch,
    pub reference_model: Option<String>,
    pub window: Option<ModelWindow>,
}

impl ModelContextPolicy {
    pub fn resolve(binding: &ModelBinding) -> Self {
        let Some((model, family)) = registration(binding) else {
            return Self::default();
        };
        family.resolve(model)
    }

    pub fn with_configured_window(mut self, tokens: u64) -> Self {
        self.window = Some(match self.window {
            Some(known) => ModelWindow {
                context_tokens: known.context_tokens.min(tokens),
                ..known
            },
            None => ModelWindow {
                context_tokens: tokens,
                input_tokens: None,
                output_tokens: None,
                source: WindowSource::ConnectionOverride,
            },
        });
        self
    }
}

impl Default for ModelContextPolicy {
    fn default() -> Self {
        Self {
            strategy: ContextStrategy::ProtocolDefaultV1,
            selection: PolicyMatch::ProtocolDefault,
            reference_model: None,
            window: None,
        }
    }
}

#[derive(Clone, Copy)]
struct Registration {
    reference: &'static str,
    alias: Option<&'static str>,
    strategy: ContextStrategy,
    window: ModelWindow,
}

impl Registration {
    fn policy(&self, selection: PolicyMatch, window: Option<ModelWindow>) -> ModelContextPolicy {
        ModelContextPolicy {
            strategy: self.strategy,
            selection,
            reference_model: Some(self.reference.into()),
            window,
        }
    }
}

fn registration(binding: &ModelBinding) -> Option<(&str, Family)> {
    match binding {
        ModelBinding::Responses {
            model, endpoint, ..
        } if endpoint == OPENAI_ENDPOINT => Some((
            model,
            Family {
                versions: &[SOL],
                revision: sol_revision,
            },
        )),
        ModelBinding::Messages {
            vendor: MessagesVendor::DeepSeek,
            model,
            endpoint,
            ..
        } if endpoint == DEEPSEEK_MESSAGES_ENDPOINT => Some((
            model,
            Family {
                versions: &[FLASH],
                revision: flash_revision,
            },
        )),
        ModelBinding::Messages {
            vendor: MessagesVendor::Anthropic,
            model,
            endpoint,
            ..
        } if endpoint == BIGMODEL_MESSAGES_ENDPOINT => Some((
            model,
            Family {
                versions: &[GLM],
                revision: glm_revision,
            },
        )),
        _ => None,
    }
}

const SOL: Registration = Registration {
    reference: "gpt-6.2-sol",
    alias: None,
    strategy: ContextStrategy::OpenAiSolV1,
    window: ModelWindow {
        context_tokens: 1_050_000,
        input_tokens: Some(922_000),
        output_tokens: Some(128_000),
        source: WindowSource::OfficialResponses,
    },
};

const FLASH: Registration = Registration {
    reference: "deepseek-v4.1-flash-1017",
    alias: Some("deepseek-flash"),
    strategy: ContextStrategy::DeepSeekFlashV1,
    window: ModelWindow {
        context_tokens: 1_048_576,
        input_tokens: None,
        output_tokens: Some(393_216),
        source: WindowSource::DeepSeekModelCatalog,
    },
};

const GLM: Registration = Registration {
    reference: "glm-5.4",
    alias: None,
    strategy: ContextStrategy::BigModelGlmV1,
    window: ModelWindow {
        // BigModel advertises 1M / 128K for the model. Use the decimal bounds until
        // the Messages endpoint has an independently verified exact limit.
        context_tokens: 1_000_000,
        input_tokens: None,
        output_tokens: Some(128_000),
        source: WindowSource::BigModelModelDeclaration,
    },
};

struct Family {
    versions: &'static [Registration],
    revision: fn(&str) -> Option<(u16, u32)>,
}

impl Family {
    fn resolve(&self, model: &str) -> ModelContextPolicy {
        if let Some(exact) = self.versions.iter().find(|entry| model == entry.reference) {
            return exact.policy(PolicyMatch::Exact, Some(exact.window));
        }
        if let Some(alias) = self
            .versions
            .iter()
            .find(|entry| entry.alias == Some(model))
        {
            return alias.policy(PolicyMatch::DocumentedAlias, Some(alias.window));
        }
        let Some(requested) = (self.revision)(model) else {
            return ModelContextPolicy::default();
        };
        self.versions
            .iter()
            .filter_map(|entry| Some(((self.revision)(entry.reference)?, entry)))
            .filter(|(version, _)| *version < requested)
            .max_by_key(|(version, _)| *version)
            .map_or_else(ModelContextPolicy::default, |(_, entry)| {
                // A neighboring version supplies behavior only. Its limits need separate evidence.
                entry.policy(PolicyMatch::NearestCompatible, None)
            })
    }
}

fn sol_revision(model: &str) -> Option<(u16, u32)> {
    let (minor, variant) = model.strip_prefix("gpt-6.")?.split_once('-')?;
    let minor = minor.parse().ok()?;
    let date = variant.strip_prefix("sol")?;
    match date {
        "" => Some((minor, 0)),
        date => Some((minor, snapshot_date(date.strip_prefix('-')?)?)),
    }
}

fn flash_revision(model: &str) -> Option<(u16, u32)> {
    let (minor, variant) = model.strip_prefix("deepseek-v4.")?.split_once('-')?;
    let minor = minor.parse().ok()?;
    match variant {
        "flash" => Some((minor, 0)),
        variant => {
            let date = variant
                .strip_prefix("flash-")
                .filter(|date| date.len() == 4)?;
            Some((minor, date.parse().ok()?))
        }
    }
}

fn glm_revision(model: &str) -> Option<(u16, u32)> {
    let version = model.strip_prefix("glm-5.")?;
    let (minor, patch) = version.split_once('.').unwrap_or((version, "0"));
    Some((minor.parse().ok()?, patch.parse().ok()?))
}

fn snapshot_date(value: &str) -> Option<u32> {
    let mut parts = value.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (year, month, day): (u32, u32, u32) =
        (year.parse().ok()?, month.parse().ok()?, day.parse().ok()?);
    ((2026..=2099).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day))
        .then_some(year * 10_000 + month * 100 + day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MessagesThinking;

    fn responses(model: &str, endpoint: &str) -> ModelBinding {
        ModelBinding::Responses {
            model: model.into(),
            endpoint: endpoint.into(),
            api_key_env: None,
        }
    }

    fn messages(model: &str, vendor: MessagesVendor, endpoint: &str) -> ModelBinding {
        ModelBinding::Messages {
            model: model.into(),
            vendor,
            endpoint: endpoint.into(),
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        }
    }

    #[test]
    fn windows_use_endpoint_capabilities_and_the_exact_model() {
        let sol = ModelContextPolicy::resolve(&responses("gpt-6.2-sol", OPENAI_ENDPOINT));
        let window = sol.window.unwrap();
        assert_eq!(sol.selection, PolicyMatch::Exact);
        assert!(window.output_room(922_000) > 100_000);
        assert_eq!(window.output_room(922_001), 0);
        assert_eq!(window.output_room(0), 128_000);

        let flash = messages(
            "deepseek-flash",
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
        );
        let policy = ModelContextPolicy::resolve(&flash);
        assert_eq!(policy.selection, PolicyMatch::DocumentedAlias);
        assert_eq!(
            policy.reference_model.as_deref(),
            Some("deepseek-v4.1-flash-1017")
        );
        assert_eq!(policy.window.unwrap().context_tokens, 1_048_576);
        assert_eq!(policy.window.unwrap().output_room(0), 393_216);

        let glm = messages(
            "glm-5.4",
            MessagesVendor::Anthropic,
            BIGMODEL_MESSAGES_ENDPOINT,
        );
        let policy = ModelContextPolicy::resolve(&glm);
        assert_eq!(policy.window.unwrap().context_tokens, 1_000_000);
        assert_eq!(policy.window.unwrap().output_room(0), 128_000);
        assert_eq!(
            serde_json::from_value::<ModelContextPolicy>(serde_json::to_value(&policy).unwrap())
                .unwrap(),
            policy
        );
    }

    #[test]
    fn neighboring_versions_inherit_behavior_without_copying_window_claims() {
        let cases = [
            (
                responses("gpt-6.2-sol-2026-12-05", OPENAI_ENDPOINT),
                ContextStrategy::OpenAiSolV1,
            ),
            (
                responses("gpt-6.3-sol", OPENAI_ENDPOINT),
                ContextStrategy::OpenAiSolV1,
            ),
            (
                messages(
                    "deepseek-v4.2-flash",
                    MessagesVendor::DeepSeek,
                    DEEPSEEK_MESSAGES_ENDPOINT,
                ),
                ContextStrategy::DeepSeekFlashV1,
            ),
            (
                messages(
                    "glm-5.4.1",
                    MessagesVendor::Anthropic,
                    BIGMODEL_MESSAGES_ENDPOINT,
                ),
                ContextStrategy::BigModelGlmV1,
            ),
        ];
        for (binding, strategy) in cases {
            let policy = ModelContextPolicy::resolve(&binding);
            assert_eq!(policy.strategy, strategy);
            assert_eq!(policy.selection, PolicyMatch::NearestCompatible);
            assert!(policy.window.is_none());
            assert_eq!(
                policy
                    .with_configured_window(512_000)
                    .window
                    .unwrap()
                    .context_tokens,
                512_000
            );
        }
    }

    #[test]
    fn nearest_prefers_the_latest_eligible_prior_version() {
        static VERSIONS: &[Registration] = &[
            Registration {
                reference: "glm-5.7",
                ..GLM
            },
            GLM,
            Registration {
                reference: "glm-5.5",
                ..GLM
            },
        ];
        let family = Family {
            versions: VERSIONS,
            revision: glm_revision,
        };
        let resolved = family.resolve("glm-5.6");
        assert_eq!(resolved.reference_model.as_deref(), Some("glm-5.5"));
        assert_eq!(resolved.selection, PolicyMatch::NearestCompatible);
    }

    #[test]
    fn unknown_routes_and_variants_use_the_protocol_default() {
        let cases = [
            responses("gpt-6.2-sol", "https://example.invalid/v1/responses"),
            responses("gpt-6.2-sol-preview", OPENAI_ENDPOINT),
            responses("gpt-6.1-sol", OPENAI_ENDPOINT),
            messages(
                "deepseek-v4.2-pro",
                MessagesVendor::DeepSeek,
                DEEPSEEK_MESSAGES_ENDPOINT,
            ),
            messages(
                "glm-5.4",
                MessagesVendor::Anthropic,
                "https://example.invalid/v1/messages",
            ),
        ];
        for binding in cases {
            assert_eq!(
                ModelContextPolicy::resolve(&binding),
                ModelContextPolicy::default()
            );
        }
    }
}
