//! Release PTY entry point: production TUI with isolated loopback configuration.
use anyhow::{Context, Result};
fn main() -> Result<()> {
    let mut config = baize_config::BaizeConfig::default();
    config.daemon.port = std::env::var("BAIZE_ACCEPTANCE_PORT")
        .context("Isolated acceptance port required")?
        .parse()
        .context("Invalid acceptance port")?;
    anyhow::ensure!(
        config.daemon.port != 0 && std::env::var_os("BAIZE_DATA_DIR").is_some(),
        "Isolated port and data directory required"
    );
    baize_tui::run_with_config(config)
}
