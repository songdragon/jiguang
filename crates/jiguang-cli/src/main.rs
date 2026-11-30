use std::{path::PathBuf, process::ExitCode};

use clap::{Args, Parser, Subcommand, ValueEnum};
use jiguang_core::run::RunOutcome;

mod commands;
mod render;

#[derive(Parser)]
#[command(about = "Run, inspect and resume a local coding agent in a Git workspace.")]
struct Cli {
    #[arg(long, global = true, value_name = "PATH")]
    workspace: Option<PathBuf>,
    #[arg(long, global = true, value_name = "PATH")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Start a coding task.
    Run {
        goal: String,
        #[arg(long, value_name = "TEXT")]
        constraint: Vec<String>,
        /// Register an acceptance command as a JSON argv array. IDs are check-1, check-2, etc.
        #[arg(long, required = true, value_name = "JSON_ARGV", value_parser = parse_argv)]
        verify: Vec<CommandArgs>,
        /// Permit an additional exact command for the task.
        #[arg(long, value_name = "JSON_ARGV", value_parser = parse_argv)]
        allow_command: Vec<CommandArgs>,
        #[command(flatten)]
        model: ModelOptions,
        #[command(flatten)]
        budget: BudgetOptions,
    },
    /// Report the latest task or one selected by ID.
    Status {
        task: Option<String>,
        /// Print durable events as JSON Lines.
        #[arg(long)]
        events: bool,
        /// Return events following this sequence number.
        #[arg(long, requires = "events", default_value_t = 0)]
        after: u64,
        #[arg(long, conflicts_with = "events")]
        json: bool,
    },
    /// Reconcile an interrupted operation and continue a task.
    Resume {
        task: Option<String>,
        #[arg(long, value_name = "TEXT")]
        input: Option<String>,
        /// Approve an exact command for this run.
        #[arg(long, value_name = "JSON_ARGV", value_parser = parse_argv)]
        allow_command: Vec<CommandArgs>,
        /// Confirm that you inspected an ambiguous interrupted operation.
        #[arg(long)]
        acknowledge_uncertain: bool,
        #[command(flatten)]
        model: ModelOptions,
        #[command(flatten)]
        budget: BudgetOptions,
    },
    /// Exercise the loop in a temporary Git workspace (Fake by default).
    Demo {
        /// Skip verification in the built-in Fake script.
        #[arg(long)]
        early_stop: bool,
        #[command(flatten)]
        model: ModelOptions,
        #[command(flatten)]
        budget: BudgetOptions,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Provider {
    Fake,
    #[value(name = "openai")]
    OpenAi,
    #[value(name = "deepseek")]
    DeepSeek,
}

#[derive(Args)]
struct ModelOptions {
    /// Choose a model provider.
    #[arg(long, value_enum)]
    provider: Option<Provider>,
    /// Select a model that supports Responses API function calling.
    #[arg(long, conflicts_with = "fake_script")]
    model: Option<String>,
    /// Override the full Responses URL.
    #[arg(long, requires = "model")]
    endpoint: Option<String>,
    /// Read the bearer token from this environment variable.
    #[arg(long, requires = "model")]
    api_key_env: Option<String>,
    /// Use a JSON script of deterministic model actions.
    #[arg(long, value_name = "PATH")]
    fake_script: Option<PathBuf>,
}

#[derive(Args, Default)]
struct BudgetOptions {
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=10_000))]
    max_steps: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=10_000))]
    max_tools: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(16..=100_000_000))]
    max_tokens: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86_400))]
    timeout: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86_400))]
    request_timeout: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=4_000_000))]
    max_input_bytes: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(16..=128_000))]
    max_output_tokens: Option<u64>,
}

#[derive(Clone)]
struct CommandArgs(Vec<String>);

fn parse_argv(value: &str) -> Result<CommandArgs, String> {
    let argv: Vec<String> = serde_json::from_str(value)
        .map_err(|error| format!("Expected a JSON argv array: {error}"))?;
    jiguang_platform::tools::validate_argv(&argv).map_err(|result| result.output)?;
    Ok(CommandArgs(argv))
}

#[tokio::main]
async fn main() -> ExitCode {
    match commands::dispatch(Cli::parse()).await {
        Ok(None | Some(RunOutcome::Completed)) => ExitCode::SUCCESS,
        Ok(Some(RunOutcome::Cancelled)) => ExitCode::from(130),
        Ok(Some(_)) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("jiguang: {}", render::safe(&error));
            ExitCode::from(2)
        }
    }
}
