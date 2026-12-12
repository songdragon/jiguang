use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    baize_cli::dispatch(baize_cli::Cli::parse()).await
}
