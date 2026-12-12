//! Isolated PTY backend. Provider execution is always rejected.
use anyhow::{Context, Result};
use std::sync::Arc;
struct RejectExecution;
impl baize_daemon::AgentExecutor for RejectExecution {
    fn run_prompt(
        &self,
        _: baize_adapters::AgentPromptRequest,
        _: Option<&mut baize_adapters::AgentEventSink<'_>>,
    ) -> Result<baize_adapters::AgentRunResult> {
        anyhow::bail!("PTY acceptance forbids provider execution")
    }
}
#[tokio::main]
async fn main() -> Result<()> {
    let mut config = baize_config::BaizeConfig::default();
    config.daemon.port = std::env::var("BAIZE_ACCEPTANCE_PORT")
        .context("Isolated acceptance port required")?
        .parse()
        .context("Invalid acceptance port")?;
    anyhow::ensure!(
        config.daemon.port != 0 && std::env::var_os("BAIZE_DATA_DIR").is_some(),
        "Isolated port and data directory required"
    );
    for provider in ["codex", "antigravity"] {
        config
            .context
            .provider_token_budgets
            .insert(provider.into(), 12_000);
    }
    let address = format!("127.0.0.1:{}", config.daemon.port);
    let state = baize_daemon::AppState::with_executor(
        config,
        baize_storage::EventStore::open_default()?,
        Arc::new(RejectExecution),
    );
    let listener = tokio::net::TcpListener::bind(&address).await?;
    axum::serve(listener, baize_daemon::router(state)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixture_executor_never_calls_a_provider() {
        use baize_daemon::AgentExecutor;
        let request = baize_adapters::AgentPromptRequest {
            provider_id: baize_core::ProviderId("codex".into()),
            prompt: "must never run".into(),
            cwd: "/unavailable-pty-fixture".into(),
            session_id: None,
            image_paths: vec![],
            timeout_seconds: Some(1),
            execution_policy: baize_adapters::AgentExecutionPolicy::Deny,
        };
        assert!(RejectExecution
            .run_prompt(request, None)
            .unwrap_err()
            .to_string()
            .contains("forbids provider execution"));
    }
}
