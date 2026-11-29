use std::fmt::Write;

use jiguang_core::{
    event::{Envelope, Event, Ledger},
    ports::ToolCall,
    run::RunReport,
};
use jiguang_platform::{storage::artifacts::ArtifactStore, workspace::Workspace};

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
        ToolCall::Search { .. } => "search",
        ToolCall::ApplyPatch { .. } => "apply_patch",
        ToolCall::WriteFile { .. } => "write_file",
        ToolCall::RunCommand { .. } => "run_command",
        ToolCall::Verify { .. } => "verify",
    }
}

pub(crate) fn event(event: &Envelope) {
    match &event.event {
        Event::RunStarted { run } => eprintln!("Run: {}", run.id),
        Event::ModelStarted {
            attempt,
            input_bytes,
        } => eprintln!("Model request {attempt} ({input_bytes} bytes)"),
        Event::ModelFinished {
            error: Some(error), ..
        } => eprintln!("Model error: {}", safe(&error.message)),
        Event::ToolStarted { intent } => eprintln!("Tool: {}", tool_name(&intent.call)),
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
    missing: Option<&[String]>,
    snapshot_error: Option<&str>,
    json: bool,
) -> Result<(), String> {
    let outcome = ledger.outcome(active);
    let approval = ledger.pending_approval();
    let pending_command = approval.and_then(|exchange| match &exchange.intent.call {
        ToolCall::RunCommand { argv } => Some(argv),
        _ => None,
    });
    if json {
        let record = serde_json::json!({
            "task": ledger.task, "seq": ledger.version, "workspace_locked": active, "run": ledger.run,
            "outcome": outcome, "report": ledger.report,
            "pending_operation": ledger.pending,
            "pending_observation": ledger.pending_observation,
            "pending_approval": pending_command, "current_missing_criteria": missing,
            "snapshot_error": snapshot_error,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    println!("Task: {}", ledger.task.id);
    println!("Goal: {}", safe(&ledger.task.goal));
    let artifacts = ArtifactStore::open(workspace.state.join(&ledger.task.id).join("artifacts"))?;
    if let Some(run) = &ledger.run {
        println!("Run: {}", run.id);
        if let Some(diff) = &run.baseline_diff {
            println!(
                "Baseline diff: {}",
                safe(&artifacts.path(diff).to_string_lossy())
            );
        }
    }
    if let Some(run_report) = &ledger.report {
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
    }
    if let Some(argv) = pending_command {
        println!(
            "Pending command approval: {}",
            serde_json::to_string(argv).map_err(|error| error.to_string())?
        );
    }
    if let Some(missing) = missing.filter(|missing| !missing.is_empty()) {
        println!(
            "Checks missing on current workspace: {}",
            missing.join(", ")
        );
    }
    if let Some(error) = snapshot_error {
        println!("Workspace snapshot unavailable: {}", safe(error));
    }
    Ok(())
}
