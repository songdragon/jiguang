use std::{path::PathBuf, process::ExitCode};

use clap::{Args, Parser, Subcommand, ValueEnum};
use jiguang_core::{run::RunOutcome, task::AcceptanceCriterion};

mod commands;
mod inspection;
mod project;
mod render;
mod task_file;

fn parse_query(s: &str) -> Result<String, String> {
    if s.trim().is_empty() {
        return Err("Query cannot be empty or whitespace only.".into());
    }
    Ok(s.to_string())
}

#[derive(Parser)]
#[command(about = "Manage project behavior and evidence across native and built-in coding agents.")]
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
    /// Show project health, changed behaviors and next action without using a model.
    Today,
    /// Trace decisions, inspect impact and verify registered project behaviors.
    #[command(subcommand)]
    Project(project::Command),
    /// Open the Baize terminal workbench, or use its native agent commands.
    Workbench(baize_cli::Cli),
    /// Run the native session service used by the workbench.
    Daemon,
    /// Start a coding task.
    Run {
        #[arg(required_unless_present = "task_file")]
        goal: Option<String>,
        /// Load the goal, constraints and required checks from one JSON file.
        #[arg(long, value_name = "PATH", conflicts_with_all = ["goal", "constraint", "verify", "accept"])]
        task_file: Option<PathBuf>,
        #[arg(long, value_name = "TEXT")]
        constraint: Vec<String>,
        /// Register an acceptance command as a JSON argv array. IDs are check-1, check-2, etc.
        #[arg(long, required_unless_present_any = ["accept", "task_file", "project"], value_name = "JSON_ARGV", value_parser = parse_argv)]
        verify: Vec<CommandArgs>,
        /// Use reviewed project context and registered isolated checks (ID, changed, all).
        #[arg(long, conflicts_with_all = ["accept","verify","task_file"])]
        project: Option<String>,
        /// Register a check with id, requirement and argv. Optional after_write names a trigger file.
        #[arg(long, value_name = "JSON_CHECK", value_parser = parse_accept)]
        accept: Vec<AcceptanceCriterion>,
        /// Permit an additional exact command for the task.
        #[arg(long, value_name = "JSON_ARGV", value_parser = parse_argv)]
        allow_command: Vec<CommandArgs>,
        /// Use an authorized single-file rustfmt during focused closeout of this check.
        #[arg(long, requires = "allow_command", value_name = "CHECK_ID")]
        format_on_closeout: Option<String>,
        /// Ask the model to review the working-tree diff and task contract before completion.
        #[arg(long)]
        review_before_completion: bool,
        /// Use the raw-history comparison loop for this single fresh run.
        #[arg(long, conflicts_with_all = ["review_before_completion", "format_on_closeout"])]
        minimal_loop: bool,
        /// Bound the number of runs in this invocation, including budget continuations.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=20))]
        max_runs: u8,
        #[command(flatten)]
        model: ModelOptions,
        #[command(flatten)]
        budget: BudgetOptions,
    },
    /// List recently updated tasks in this workspace.
    Tasks {
        /// Maximum number of tasks to list.
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
        /// Print task summaries as a JSON array.
        #[arg(long)]
        json: bool,
        /// Filter tasks by their current goal.
        #[arg(long, value_parser = parse_query)]
        query: Option<String>,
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
        /// Clear accumulated resume input before applying the current --input.
        #[arg(long)]
        clear_input: bool,
        /// Approve an exact command for this run.
        #[arg(long, value_name = "JSON_ARGV", value_parser = parse_argv)]
        allow_command: Vec<CommandArgs>,
        /// Use an authorized single-file rustfmt during focused closeout of this check.
        #[arg(long, requires = "allow_command", value_name = "CHECK_ID")]
        format_on_closeout: Option<String>,
        /// Review the working-tree diff before completion, including an already checked task.
        #[arg(long)]
        review_before_completion: bool,
        /// Repair the regression for this registered check. Supply the finding in --input.
        #[arg(long, requires = "input", value_name = "CHECK_ID")]
        repair_regression: Option<String>,
        /// Confirm that you inspected an ambiguous interrupted operation.
        #[arg(long)]
        acknowledge_uncertain: bool,
        /// Bound the number of runs in this invocation, including budget continuations.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=20))]
        max_runs: u8,
        #[command(flatten)]
        model: ModelOptions,
        #[command(flatten)]
        budget: BudgetOptions,
    },
    /// Revise a task's goal, constraints or required checks without starting a run.
    Revise {
        task: Option<String>,
        /// Replace the goal, constraints and required checks from one JSON file.
        #[arg(long, value_name = "PATH", conflicts_with_all = ["goal", "constraint", "clear_constraints", "verify", "accept"])]
        task_file: Option<PathBuf>,
        #[arg(long)]
        goal: Option<String>,
        /// Replace all task constraints with the supplied values.
        #[arg(long, conflicts_with = "clear_constraints")]
        constraint: Vec<String>,
        #[arg(long)]
        clear_constraints: bool,
        /// Replace the task's required checks. Can be combined with --accept.
        #[arg(long, value_name = "JSON_ARGV", value_parser = parse_argv)]
        verify: Vec<CommandArgs>,
        /// Replace the task's required checks. Optional after_write names a trigger file.
        #[arg(long, value_name = "JSON_CHECK", value_parser = parse_accept)]
        accept: Vec<AcceptanceCriterion>,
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
    Anthropic,
    #[value(name = "bigmodel", alias = "glm")]
    BigModel,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ProtocolChoice {
    Responses,
    Messages,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ThinkingChoice {
    Disabled,
    Enabled,
    Adaptive,
}

#[derive(Clone, Copy, ValueEnum)]
enum ProfileChoice {
    Auto,
    Baseline,
    #[value(name = "baseline-v2")]
    BaselineV2,
    BaselineV3,
    BaselineV4,
    Adaptive,
    #[value(name = "openai-responses-v1")]
    OpenAiResponsesV1,
    #[value(name = "openai-responses-v2")]
    OpenAiResponsesV2,
    #[value(name = "openai-responses-v3")]
    OpenAiResponsesV3,
    #[value(name = "openai-responses-v4")]
    OpenAiResponsesV4,
    #[value(name = "openai-responses-v5")]
    OpenAiResponsesV5,
    #[value(name = "openai-responses-v6")]
    OpenAiResponsesV6,
    #[value(name = "openai-responses-v7")]
    OpenAiResponsesV7,
    #[value(name = "openai-responses-v8")]
    OpenAiResponsesV8,
    #[value(name = "openai-responses-v9")]
    OpenAiResponsesV9,
    #[value(name = "deepseek-v4-pro")]
    DeepSeekV4Pro,
    #[value(name = "deepseek-v4-pro-v2")]
    DeepSeekV4ProV2,
    #[value(name = "deepseek-flash-messages")]
    DeepSeekFlashMessages,
    #[value(name = "deepseek-flash-messages-v2")]
    DeepSeekFlashMessagesV2,
    #[value(name = "deepseek-flash-messages-v3")]
    DeepSeekFlashMessagesV3,
    #[value(name = "deepseek-flash-messages-v4")]
    DeepSeekFlashMessagesV4,
    #[value(name = "deepseek-flash-messages-v5")]
    DeepSeekFlashMessagesV5,
    #[value(name = "deepseek-flash-messages-v7")]
    DeepSeekFlashMessagesV7,
    #[value(name = "deepseek-flash-messages-v8")]
    DeepSeekFlashMessagesV8,
    #[value(name = "deepseek-flash-messages-v9")]
    DeepSeekFlashMessagesV9,
    #[value(name = "deepseek-flash-messages-v10")]
    DeepSeekFlashMessagesV10,
    #[value(name = "deepseek-flash-messages-v11")]
    DeepSeekFlashMessagesV11,
    #[value(name = "deepseek-flash-messages-v12")]
    DeepSeekFlashMessagesV12,
    #[value(name = "deepseek-flash-messages-v13")]
    DeepSeekFlashMessagesV13,
    #[value(name = "deepseek-flash-messages-v14")]
    DeepSeekFlashMessagesV14,
    #[value(name = "deepseek-flash-messages-v15")]
    DeepSeekFlashMessagesV15,
    #[value(name = "deepseek-flash-messages-v16")]
    DeepSeekFlashMessagesV16,
    #[value(name = "deepseek-flash-messages-v17")]
    DeepSeekFlashMessagesV17,
    #[value(name = "deepseek-flash-messages-v18")]
    DeepSeekFlashMessagesV18,
    #[value(name = "deepseek-flash-messages-v19")]
    DeepSeekFlashMessagesV19,
}

#[derive(Args)]
struct ModelOptions {
    /// Choose a model provider.
    #[arg(long, value_enum)]
    provider: Option<Provider>,
    /// Select a model that supports tool calling.
    #[arg(long, conflicts_with = "fake_script")]
    model: Option<String>,
    /// Select a protocol supported by the provider.
    #[arg(long, value_enum, requires = "model")]
    protocol: Option<ProtocolChoice>,
    /// Set Messages thinking mode. Official Flash and GLM-5.4 normally use high reasoning.
    #[arg(long, value_enum, requires = "model")]
    thinking: Option<ThinkingChoice>,
    /// Choose a versioned prompt and tool profile. New runs normally use auto.
    #[arg(long, value_enum)]
    profile: Option<ProfileChoice>,
    /// Override the full protocol endpoint URL.
    #[arg(long, requires = "model")]
    endpoint: Option<String>,
    /// Read the API credential from this environment variable.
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
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=16_777_216))]
    max_input_bytes: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(16..=393_216))]
    max_output_tokens: Option<u64>,
    /// Declare an unknown endpoint's window, or narrow a known window for replay.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1_024..=4_000_000))]
    context_window_tokens: Option<u64>,
}

#[derive(Clone)]
struct CommandArgs(Vec<String>);

fn parse_argv(value: &str) -> Result<CommandArgs, String> {
    let argv: Vec<String> = serde_json::from_str(value)
        .map_err(|error| format!("Expected a JSON argv array: {error}"))?;
    jiguang_platform::tools::validate_argv(&argv).map_err(|result| result.output)?;
    Ok(CommandArgs(argv))
}

fn parse_accept(value: &str) -> Result<AcceptanceCriterion, String> {
    let check: AcceptanceCriterion = serde_json::from_str(value).map_err(|error| {
        format!("Expected an acceptance check with id, requirement and argv: {error}")
    })?;
    jiguang_platform::tools::validate_argv(&check.argv).map_err(|result| result.output)?;
    Ok(check)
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
