use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub mod project;

const KNOWN_PROVIDERS: &[&str] = &["codex", "antigravity", "gemini", "copilot", "opencode"];
const COMMAND_POLICIES: &[&str] = &["ask", "allow_project", "deny"];
const CHECKPOINT_POLICIES: &[&str] = &["before_handoff", "off"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaizeConfig {
    pub daemon: DaemonConfig,
    pub workspace: WorkspaceConfig,
    #[serde(default)]
    pub routing: RoutingConfig,
    #[serde(default)]
    pub context: ContextConfig,
    pub providers: ProviderConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    pub command_policy: String,
    pub checkpoint_policy: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub order: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextConfig {
    #[serde(default)]
    pub provider_token_budgets: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingConfig {
    #[serde(default = "default_sticky_window_minutes")]
    pub sticky_window_minutes: u16,
    #[serde(default = "default_quota_switch_threshold_percent")]
    pub quota_switch_threshold_percent: u8,
    #[serde(default = "default_failure_threshold_count")]
    pub failure_threshold_count: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigValidation {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Default for BaizeConfig {
    fn default() -> Self {
        Self {
            daemon: DaemonConfig {
                host: "127.0.0.1".to_string(),
                port: 7878,
            },
            workspace: WorkspaceConfig {
                command_policy: "ask".to_string(),
                checkpoint_policy: "before_handoff".to_string(),
            },
            routing: RoutingConfig::default(),
            context: ContextConfig::default(),
            providers: ProviderConfig {
                order: vec![
                    "codex".to_string(),
                    "antigravity".to_string(),
                    "opencode".to_string(),
                    "copilot".to_string(),
                ],
            },
        }
    }
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            sticky_window_minutes: default_sticky_window_minutes(),
            quota_switch_threshold_percent: default_quota_switch_threshold_percent(),
            failure_threshold_count: default_failure_threshold_count(),
        }
    }
}

fn default_sticky_window_minutes() -> u16 {
    30
}

fn default_quota_switch_threshold_percent() -> u8 {
    10
}

fn default_failure_threshold_count() -> u8 {
    3
}

pub fn default_config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("baize")
        .join("config.toml")
}

// The combined executable and its auto-started daemon select the same local
// namespace before dispatch. Standalone Baize keeps its existing address and DB.
static WORKBENCH: std::sync::OnceLock<(u16, PathBuf)> = std::sync::OnceLock::new();

pub fn use_jiguang_workbench() -> Result<()> {
    let port = workbench_port(std::env::var("JIGUANG_WORKBENCH_PORT").ok().as_deref())?;
    let data = std::env::var_os("JIGUANG_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|d| d.join("jiguang")))
        .context("Set JIGUANG_DATA_DIR to a private data directory")?
        .join("workbench");
    anyhow::ensure!(
        data.is_absolute(),
        "Workbench data directory must be absolute"
    );
    let choice = (port, data);
    anyhow::ensure!(
        WORKBENCH.get_or_init(|| choice.clone()) == &choice,
        "Workbench namespace changed during execution"
    );
    Ok(())
}

fn workbench_port(value: Option<&str>) -> Result<u16> {
    let port = value
        .unwrap_or("7879")
        .parse::<u16>()
        .context("Invalid JIGUANG_WORKBENCH_PORT")?;
    anyhow::ensure!(port != 0, "Workbench port must be nonzero");
    Ok(port)
}

pub fn workbench_data() -> Option<&'static Path> {
    WORKBENCH.get().map(|(_, dir)| dir.as_path())
}

pub fn load_or_default() -> Result<BaizeConfig> {
    let mut config = load_file()?;
    if let Some((port, _)) = WORKBENCH.get() {
        config.daemon.host = "127.0.0.1".into();
        config.daemon.port = *port;
    }
    Ok(config)
}

fn load_file() -> Result<BaizeConfig> {
    let path = default_config_path();
    if !path.exists() {
        return Ok(BaizeConfig::default());
    }

    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read config at {}", path.display()))?;
    parse_config(&raw).with_context(|| format!("failed to parse config at {}", path.display()))
}

pub fn parse_config(raw: &str) -> Result<BaizeConfig> {
    toml::from_str(raw).context("failed to parse config")
}

pub fn default_config_toml() -> Result<String> {
    toml::to_string_pretty(&BaizeConfig::default()).context("failed to serialize default config")
}

pub fn init_default_config(force: bool) -> Result<PathBuf> {
    let path = default_config_path();
    write_default_config(path, force)
}

pub fn write_default_config(path: impl AsRef<Path>, force: bool) -> Result<PathBuf> {
    let path = path.as_ref();
    if path.exists() && !force {
        bail!("config already exists at {}", path.display());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(path, default_config_toml()?)
        .with_context(|| format!("failed to write config at {}", path.display()))?;
    Ok(path.to_path_buf())
}

pub fn validate_config(config: &BaizeConfig) -> ConfigValidation {
    let mut errors = Vec::new();
    let warnings = Vec::new();

    if config.daemon.host.trim().is_empty() {
        errors.push("daemon.host must not be empty".to_string());
    }
    if !COMMAND_POLICIES.contains(&config.workspace.command_policy.as_str()) {
        errors.push(format!(
            "workspace.command_policy must be one of: {}",
            COMMAND_POLICIES.join(", ")
        ));
    }
    if !CHECKPOINT_POLICIES.contains(&config.workspace.checkpoint_policy.as_str()) {
        errors.push(format!(
            "workspace.checkpoint_policy must be one of: {}",
            CHECKPOINT_POLICIES.join(", ")
        ));
    }
    if config.providers.order.is_empty() {
        errors.push("providers.order must not be empty".to_string());
    }
    if config.routing.sticky_window_minutes > 1440 {
        errors.push("routing.sticky_window_minutes must be <= 1440".to_string());
    }
    if config.routing.quota_switch_threshold_percent > 100 {
        errors.push("routing.quota_switch_threshold_percent must be <= 100".to_string());
    }
    if config.routing.failure_threshold_count == 0 {
        errors.push("routing.failure_threshold_count must be greater than 0".to_string());
    }
    for (provider, budget) in &config.context.provider_token_budgets {
        if !KNOWN_PROVIDERS.contains(&provider.as_str()) {
            errors.push(format!(
                "context.provider_token_budgets contains unknown provider: {provider}"
            ));
        }
        if *budget == 0 {
            errors.push(format!(
                "context.provider_token_budgets.{provider} must be greater than 0"
            ));
        }
    }

    let mut seen = HashSet::new();
    for provider in &config.providers.order {
        if !seen.insert(provider.as_str()) {
            errors.push(format!(
                "providers.order contains duplicate provider: {provider}"
            ));
        }
        if !KNOWN_PROVIDERS.contains(&provider.as_str()) {
            errors.push(format!(
                "providers.order contains unknown provider: {provider}"
            ));
        }
    }

    ConfigValidation {
        valid: errors.is_empty(),
        errors,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_port_is_separate_and_stable() {
        assert_eq!(workbench_port(None).unwrap(), 7879);
        assert_eq!(workbench_port(Some("19983")).unwrap(), 19983);
        assert!(workbench_port(Some("0")).is_err());
        assert!(workbench_port(Some("bad")).is_err());
    }

    #[test]
    fn default_config_uses_codex_antigravity_first() {
        let config = BaizeConfig::default();

        assert_eq!(config.daemon.host, "127.0.0.1");
        assert_eq!(config.daemon.port, 7878);
        assert_eq!(config.providers.order[0], "codex");
        assert_eq!(config.providers.order[1], "antigravity");
        assert_eq!(config.providers.order[2], "opencode");
        assert_eq!(config.workspace.command_policy, "ask");
        assert_eq!(config.routing.sticky_window_minutes, 30);
        assert_eq!(config.routing.quota_switch_threshold_percent, 10);
        assert_eq!(config.routing.failure_threshold_count, 3);
    }

    #[test]
    fn parses_toml_config() {
        let config = parse_config(
            r#"
            [daemon]
            host = "0.0.0.0"
            port = 9000

            [workspace]
            command_policy = "allow_project"
            checkpoint_policy = "off"

            [routing]
            sticky_window_minutes = 45
            quota_switch_threshold_percent = 15
            failure_threshold_count = 2

            [context.provider_token_budgets]
            codex = 32000
            antigravity = 20000

            [providers]
            order = ["gemini", "codex"]
            "#,
        )
        .expect("config should parse");

        assert_eq!(config.daemon.host, "0.0.0.0");
        assert_eq!(config.daemon.port, 9000);
        assert_eq!(config.workspace.command_policy, "allow_project");
        assert_eq!(config.routing.sticky_window_minutes, 45);
        assert_eq!(config.routing.quota_switch_threshold_percent, 15);
        assert_eq!(config.routing.failure_threshold_count, 2);
        assert_eq!(
            config.context.provider_token_budgets.get("codex"),
            Some(&32_000)
        );
        assert_eq!(config.providers.order, vec!["gemini", "codex"]);
    }

    #[test]
    fn parses_legacy_config_without_routing_section() {
        let config = parse_config(
            r#"
            [daemon]
            host = "127.0.0.1"
            port = 7878

            [workspace]
            command_policy = "ask"
            checkpoint_policy = "before_handoff"

            [providers]
            order = ["codex", "gemini"]
            "#,
        )
        .expect("legacy config should parse");

        assert_eq!(config.routing.sticky_window_minutes, 30);
        assert_eq!(config.routing.quota_switch_threshold_percent, 10);
        assert_eq!(config.routing.failure_threshold_count, 3);
        assert!(config.context.provider_token_budgets.is_empty());
    }

    #[test]
    fn default_config_toml_round_trips() {
        let raw = default_config_toml().expect("toml");
        let config = parse_config(&raw).expect("parse");

        assert_eq!(config.daemon.host, "127.0.0.1");
        assert_eq!(config.providers.order[0], "codex");
        assert!(raw.contains("[providers]"));
        assert!(raw.contains("[routing]"));
    }

    #[test]
    fn write_default_config_refuses_to_overwrite_without_force() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");

        write_default_config(&path, false).expect("write");
        let error = write_default_config(&path, false).expect_err("overwrite should fail");

        assert!(error.to_string().contains("config already exists"));
    }

    #[test]
    fn write_default_config_overwrites_with_force() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        fs::write(&path, "not toml").expect("seed");

        write_default_config(&path, true).expect("overwrite");

        let config = parse_config(&fs::read_to_string(path).expect("read")).expect("parse");
        assert_eq!(config.daemon.port, 7878);
    }

    #[test]
    fn validates_default_config() {
        let validation = validate_config(&BaizeConfig::default());

        assert!(validation.valid);
        assert!(validation.errors.is_empty());
    }

    #[test]
    fn validation_reports_invalid_values() {
        let mut config = BaizeConfig::default();
        config.daemon.host = " ".to_string();
        config.workspace.command_policy = "always".to_string();
        config.workspace.checkpoint_policy = "sometimes".to_string();
        config.routing.sticky_window_minutes = 1441;
        config.routing.quota_switch_threshold_percent = 101;
        config.routing.failure_threshold_count = 0;
        config
            .context
            .provider_token_budgets
            .insert("codex".to_string(), 0);
        config.providers.order = vec![
            "codex".to_string(),
            "codex".to_string(),
            "unknown".to_string(),
        ];

        let validation = validate_config(&config);

        assert!(!validation.valid);
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("daemon.host")));
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("duplicate provider: codex")));
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("unknown provider: unknown")));
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("sticky_window_minutes")));
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("quota_switch_threshold_percent")));
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("failure_threshold_count")));
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("codex") && error.contains("greater than 0")));
    }

    #[test]
    fn validation_reports_unknown_context_budget_provider() {
        let mut config = BaizeConfig::default();
        config
            .context
            .provider_token_budgets
            .insert("unknown".to_string(), 10_000);

        let validation = validate_config(&config);

        assert!(!validation.valid);
        assert!(validation
            .errors
            .iter()
            .any(|error| error.contains("unknown provider: unknown")));
    }
}
