use super::*;
use std::path::PathBuf;

#[derive(Debug, Subcommand)]
pub(super) enum ContextCommand {
    Plan {
        #[arg(long)]
        keep: Vec<String>,
    },
    Apply {
        plan_id: String,
        #[arg(long)]
        keep: Vec<String>,
        #[arg(long)]
        summary_file: Option<PathBuf>,
        #[arg(long)]
        confirm_resolved: bool,
        #[arg(long)]
        confirm_summary: bool,
    },
    History,
    Source {
        event_id: String,
    },
    Revoke {
        compaction_id: String,
    },
}

fn body(command: ContextCommand) -> Result<Value> {
    Ok(match command {
        ContextCommand::Plan { keep } => json!({"action":"plan","keep_event_ids":keep}),
        ContextCommand::Apply {
            plan_id,
            keep,
            summary_file,
            confirm_resolved,
            confirm_summary,
        } => {
            anyhow::ensure!(confirm_resolved&&confirm_summary,"Review source requests and summary, then pass --confirm-resolved --confirm-summary");
            let summary = summary_file
                .map(|path| {
                    let mut text = String::new();
                    std::fs::File::open(path)?
                        .take(24_001)
                        .read_to_string(&mut text)?;
                    Ok::<_, std::io::Error>(text)
                })
                .transpose()
                .context("Cannot read summary file")?;
            anyhow::ensure!(
                summary
                    .as_ref()
                    .is_none_or(|s| !s.trim().is_empty() && s.len() <= 24_000),
                "Summary must be 1..24000 bytes"
            );
            json!({"action":"apply","plan_id":plan_id,"keep_event_ids":keep,"summary":summary,"confirm_resolved":true,"confirm_summary":true})
        }
        ContextCommand::History => json!({"action":"history"}),
        ContextCommand::Source { event_id } => json!({"action":"source","event_id":event_id}),
        ContextCommand::Revoke { compaction_id } => {
            json!({"action":"revoke","compaction_id":compaction_id})
        }
    })
}

pub(super) fn output(session: &str, command: ContextCommand) -> Result<String> {
    let body = body(command)?;
    let config = baize_config::load_or_default()?;
    let client = DaemonClient {
        host: config.daemon.host,
        port: config.daemon.port,
    };
    anyhow::ensure!(
        client.get_json("/runtime/status")?["runtime"]["capabilities"]["context_compaction"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "Restart daemon with context compaction support; no operation submitted"
    );
    format_output(&client.post_json(&format!("/sessions/{session}/compaction"), body)?)
}

fn format_output(value: &Value) -> Result<String> {
    anyhow::ensure!(
        value["local_command"] == true,
        "Unexpected compaction response"
    );
    Ok(format!("{}\n", serde_json::to_string_pretty(value)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cli_maps_context_commands_and_requires_review_before_applying() {
        for tail in [
            vec!["plan"],
            vec!["history"],
            vec!["source", "evt_source"],
            vec!["revoke", "evt_compact"],
            vec!["apply", "plan", "--confirm-resolved", "--confirm-summary"],
        ] {
            let mut args = vec!["baize", "context", "task_session"];
            args.extend(tail);
            assert!(
                matches!(plan_cli_action(Cli::try_parse_from(args).unwrap().command).unwrap(),CliAction::RunContext {session,..} if session=="task_session")
            );
        }
        assert!(body(ContextCommand::Apply {
            plan_id: "plan".into(),
            keep: vec![],
            summary_file: None,
            confirm_resolved: false,
            confirm_summary: true
        })
        .is_err());
        assert_eq!(
            body(ContextCommand::Plan {
                keep: vec!["evt_keep".into()]
            })
            .unwrap()["keep_event_ids"],
            json!(["evt_keep"])
        );
        assert!(Cli::try_parse_from(["baize", "context", "task", "source"]).is_err());
    }
    #[test]
    fn reads_reviewed_summary_and_formats_only_local_responses() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("summary.txt");
        std::fs::write(&file, "reviewed summary").unwrap();
        let command = |path| ContextCommand::Apply {
            plan_id: "reviewed".into(),
            keep: vec![],
            summary_file: Some(path),
            confirm_resolved: true,
            confirm_summary: true,
        };
        assert_eq!(body(command(file)).unwrap()["summary"], "reviewed summary");
        assert!(body(command(directory.path().join("missing"))).is_err());
        let value = json!({"local_command":true,"plan":{"status":"ready"}});
        assert_eq!(
            serde_json::from_str::<Value>(&format_output(&value).unwrap()).unwrap(),
            value
        );
        assert!(format_output(&json!({})).is_err());
    }
}
