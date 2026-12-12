use std::fmt::Write;

use jiguang_core::{
    completion::MissingCheck,
    event::{Envelope, Event, Ledger},
    ports::ToolCall,
    run::RunReport,
};
use jiguang_platform::{
    storage::{artifacts::ArtifactStore, sqlite::TaskSummary},
    workspace::Workspace,
};

pub(crate) fn safe(text: &str) -> String {
    let mut safe = String::new();
    for c in text.chars() {
        if c.is_control() && !matches!(c, '\n' | '\t') {
            let _ = write!(safe, "{}", c.escape_default());
        } else {
            safe.push(c);
        }
    }
    safe
}

fn tool_name(call: &ToolCall) -> &'static str {
    match call {
        ToolCall::ReadFile { .. } => "read_file",
        ToolCall::ReadArtifact { .. } => "read_artifact",
        ToolCall::SearchMemory { .. } => "search_memory",
        ToolCall::ReadMemory { .. } => "read_memory",
        ToolCall::Search { .. } => "search",
        ToolCall::ListFiles { .. } => "list_files",
        ToolCall::ApplyPatch { .. } => "apply_patch",
        ToolCall::EditFile { .. } => "edit_file",
        ToolCall::EditLines { .. } => "edit_lines",
        ToolCall::EditLineRanges { .. } => "edit_line_ranges",
        ToolCall::WriteFile { .. } => "write_file",
        ToolCall::RunCommand { .. } => "run_command",
        ToolCall::Verify { .. } => "verify",
        ToolCall::PlanChange { .. } => "plan_change",
        ToolCall::SubmitSolution { .. } => "submit_solution",
        ToolCall::VerifyCommand { .. } => "verify_command",
        ToolCall::RejectedCall { .. } => "rejected_call",
    }
}

pub(crate) fn event(event: &Envelope) {
    match &event.event {
        Event::RunStarted { run } => {
            eprintln!("Run: {}", run.id);
            eprintln!("Model profile: {}", run.profile.label());
            if let Some(policy) = &run.budget.model_policy {
                eprintln!(
                    "Context strategy: {:?} ({:?})",
                    policy.strategy, policy.selection
                );
                if run.budget.per_run_token_limit {
                    eprintln!("Run token limit: {}", run.budget.tokens);
                } else {
                    match run.budget.task_tokens {
                        Some(tokens) => eprintln!("Task token limit: {tokens}"),
                        None => eprintln!("Task token limit: unset"),
                    }
                }
                if let Some(window) = policy.window {
                    eprintln!("Model context window: {} tokens", window.context_tokens);
                } else {
                    eprintln!(
                        "Model context window unknown; configure --context-window-tokens if known."
                    );
                }
            }
        }
        Event::ContextCheckpointed { checkpoint } => {
            eprintln!(
                "Context checkpoint through tool result {} ({:?})",
                checkpoint.through_exchange, checkpoint.reason
            );
        }
        Event::ModelStarted {
            attempt,
            input_bytes,
            contract_review,
            ..
        } => {
            let purpose = if *contract_review {
                ", contract review"
            } else {
                ""
            };
            eprintln!("Model request {attempt} ({input_bytes} bytes{purpose})");
        }
        Event::ModelFinished {
            error: Some(error), ..
        } => {
            eprintln!("Model error: {}", safe(&error.message));
            if let Some(delay) = error.retry_after_ms {
                eprintln!("Provider Retry-After: {delay} ms");
            }
        }
        Event::ModelFinished {
            tool_rejection: Some(rejection),
            ..
        } => {
            for call in &rejection.batch.calls {
                for diagnostic in &call.diagnostics {
                    eprintln!(
                        "Rejected {} {}: {}",
                        safe(&call.name),
                        safe(&diagnostic.field),
                        safe(&diagnostic.message)
                    );
                }
            }
        }
        Event::ToolBatchAccepted { calls, .. } if calls.len() > 1 => {
            eprintln!(
                "Accepted {} tool calls for sequential execution",
                calls.len()
            );
        }
        Event::ToolBatchSkipped { reason, .. } => {
            eprintln!("Remaining tool calls skipped: {reason:?}")
        }
        Event::ToolStarted { intent } => eprintln!("Tool: {}", tool_name(&intent.call)),
        Event::ReviewRepairRequested { criterion_id, .. } => {
            eprintln!(
                "Contract review requested repair of {}.",
                safe(criterion_id)
            );
        }
        Event::ToolFinished {
            result, reconciled, ..
        } => {
            let action = if *reconciled {
                "Reconciled"
            } else {
                "Tool result"
            };
            eprintln!(
                "{action}: {:?} ({})",
                result.status,
                safe(result.output.lines().next().unwrap_or(""))
            );
        }
        _ => {}
    }
}

pub(crate) fn report(report: &RunReport, artifacts: &ArtifactStore) {
    println!("Run outcome: {:?}", report.outcome);
    println!("{}", safe(&report.message));
    println!(
        "Model requests: {} | Tools: {} | Known tokens: {}",
        report.steps, report.tools, report.known_tokens
    );
    if report.estimated_tokens > 0 {
        println!(
            "Reserved tokens without usage: {} ({} requests)",
            report.estimated_tokens, report.unmeasured_requests
        );
    }
    for check in &report.verified_checks {
        println!(
            "Verified {}: {}",
            check.criterion_id,
            safe(&format!("{:?}", check.argv))
        );
        for (stream, artifact) in ["stdout", "stderr"].into_iter().zip(&check.artifacts) {
            let suffix = if artifact.truncated {
                " (truncated)"
            } else {
                ""
            };
            println!(
                "  {stream}: {}{suffix}",
                safe(&artifacts.path(artifact).to_string_lossy())
            );
        }
    }
    if !report.missing_criteria.is_empty() {
        println!(
            "Missing acceptance criteria: {}",
            report.missing_criteria.join(", ")
        );
        for check in &report.missing_checks {
            println!("  {}: {}", safe(&check.criterion_id), check.reason);
        }
    }
    if let Some(diff) = &report.workspace_diff {
        let suffix = if diff.truncated { " (truncated)" } else { "" };
        println!(
            "Workspace diff: {}{suffix}",
            safe(&artifacts.path(diff).to_string_lossy())
        );
    }
}

pub(crate) fn status(
    ledger: &Ledger,
    workspace: &Workspace,
    active: bool,
    missing: Option<&[MissingCheck]>,
    snapshot_error: Option<&str>,
    json: bool,
) -> Result<(), String> {
    let outcome = ledger.outcome(active);
    let initial_run_settings = ledger
        .initial_run_settings
        .as_ref()
        .filter(|_| ledger.run.is_none());
    let approval = if outcome == Some(jiguang_core::run::RunOutcome::NeedsInput) {
        ledger.pending_approval()
    } else {
        None
    };
    let pending_command = approval.and_then(|exchange| match &exchange.intent.call {
        ToolCall::RunCommand { argv } => Some(argv),
        _ => None,
    });
    if json {
        let missing_ids = missing.map(|checks| {
            checks
                .iter()
                .map(|check| check.criterion_id.as_str())
                .collect::<Vec<_>>()
        });
        let record = serde_json::json!({
            "task": ledger.task, "seq": ledger.version, "workspace_locked": active, "run": ledger.run,
            "outcome": outcome, "report": ledger.current_report(), "initial_run_settings": initial_run_settings,
            "pending_operation": ledger.pending,
            "pending_batch": ledger.pending_batch,
            "pending_observation": ledger.pending_observation,
            "recovery_observation": ledger.recovery_observation,
            "pending_approval": pending_command, "current_missing_criteria": missing_ids,
            "current_missing_checks": missing,
            "snapshot_error": snapshot_error,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    println!("Task: {}", ledger.task.id);
    println!("Task revision: {}", ledger.task.revision);
    println!("Goal: {}", safe(&ledger.task.goal));
    let artifacts = ArtifactStore::open(workspace.state.join(&ledger.task.id).join("artifacts"))?;
    if let Some(run) = &ledger.run {
        println!("Run: {}", run.id);
        println!("Model profile: {}", run.profile.label());
        if let Some(diff) = &run.baseline_diff {
            println!(
                "Baseline diff: {}",
                safe(&artifacts.path(diff).to_string_lossy())
            );
        }
    } else if let Some(settings) = initial_run_settings {
        println!("Model profile: {}", settings.profile.label());
    }
    if let Some(run_report) = ledger.current_report() {
        report(run_report, &artifacts);
    } else {
        let state = outcome
            .map(|outcome| format!("{outcome:?}"))
            .unwrap_or_else(|| {
                if active {
                    "Running".into()
                } else {
                    "Ready".into()
                }
            });
        println!("Run outcome: {state}");
    }
    if let Some(intent) = &ledger.pending {
        println!(
            "Pending reconciliation: {} ({})",
            tool_name(&intent.call),
            intent.execution_id
        );
        if let Some(result) = &ledger.recovery_observation {
            println!("Recovery: {}", safe(&result.output));
        }
    }
    if let Some(batch) = &ledger.pending_batch {
        println!(
            "Pending tool batch: {} ({}/{} settled)",
            batch.id,
            batch.next,
            batch.calls.len()
        );
    }
    if let Some(argv) = pending_command {
        println!(
            "Pending command approval: {}",
            serde_json::to_string(argv).map_err(|error| error.to_string())?
        );
    }
    if let Some(missing) = missing.filter(|missing| !missing.is_empty()) {
        println!("Checks missing on current workspace:");
        for check in missing {
            println!("  {}: {}", safe(&check.criterion_id), check.reason);
        }
    }
    if let Some(error) = snapshot_error {
        println!("Workspace snapshot unavailable: {}", safe(error));
    }
    Ok(())
}

pub(crate) fn tasks(tasks: &[TaskSummary], json: bool) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(tasks).map_err(|error| error.to_string())?
        );
    } else if tasks.is_empty() {
        println!("This workspace has no tasks.");
    } else {
        for task in tasks {
            let goal = task.goal.replace(['\n', '\t'], " ");
            println!("{}  r{}  {}", safe(&task.id), task.revision, safe(&goal));
        }
    }
    Ok(())
}
