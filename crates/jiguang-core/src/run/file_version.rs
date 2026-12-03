use std::path::Path;

use crate::{
    model::ToolRequest,
    ports::{Effect, FileEdit, ToolCall, ToolExchange, ToolResult, ToolStatus},
};

pub(super) fn merge_versioned_edits(
    calls: &[ToolRequest],
    target: &str,
    version: usize,
) -> Option<ToolCall> {
    if calls.len() < 2 {
        return None;
    }
    let mut edits = Vec::new();
    for request in calls {
        let ToolCall::EditFile {
            path,
            version_id,
            edits: replacements,
        } = &request.call
        else {
            return None;
        };
        if path != target || *version_id != version || replacements.is_empty() {
            return None;
        }
        edits.extend(replacements.iter().cloned());
    }
    Some(ToolCall::EditFile {
        path: target.into(),
        version_id: version,
        edits,
    })
}

pub(super) fn bind_file_version(
    call: &ToolCall,
    history: &[ToolExchange],
    available: bool,
) -> Result<Option<ToolCall>, ToolResult> {
    let ToolCall::EditFile {
        path,
        version_id,
        edits,
    } = call
    else {
        return Ok(None);
    };
    if !available {
        return Err(ToolResult::new(
            ToolStatus::Error,
            "edit_file is unavailable in this profile.",
        ));
    }
    let target = Path::new(path);
    let receipt = version_id
        .checked_sub(1)
        .and_then(|index| history.get(index));
    let digest = receipt
        .and_then(ToolExchange::file_version)
        .and_then(|(read_path, digest)| (Path::new(read_path) == target).then_some(digest))
        .ok_or_else(|| invalid_version(path, *version_id, receipt, history))?;
    if let Some((offset, change)) = history[*version_id..]
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(offset, exchange)| Some((offset, exchange.confirmed_single_file_edit()?)))
        .find(|(_, change)| Path::new(&change.path) == target)
        && change.after != digest
    {
        return Err(ToolResult::new(
            ToolStatus::Error,
            format!(
                "{path} was updated by a successful write. Use its version_id={} with fragments that still match, or read the relevant range again.",
                version_id + offset + 1
            ),
        ));
    }
    Ok(Some(ToolCall::ApplyPatch {
        edits: edits
            .iter()
            .map(|edit| FileEdit {
                path: path.clone(),
                expected_sha256: digest.to_owned(),
                old: edit.old.clone(),
                new: edit.new.clone(),
            })
            .collect(),
    }))
}

fn invalid_version(
    path: &str,
    version_id: usize,
    receipt: Option<&ToolExchange>,
    history: &[ToolExchange],
) -> ToolResult {
    let reason = if let Some((recorded_path, _)) = receipt.and_then(ToolExchange::file_version) {
        format!("belongs to a recorded file version for {recorded_path:?}")
    } else {
        receipt
            .map_or("has no recorded tool result", |entry| {
                match entry.intent.call {
                    ToolCall::Search { .. } => "belongs to search",
                    ToolCall::Verify { .. } => "belongs to verify",
                    ToolCall::ListFiles { .. } => "belongs to list_files",
                    ToolCall::ReadArtifact { .. } => "belongs to read_artifact",
                    ToolCall::RunCommand { .. } => "belongs to run_command",
                    _ => "has no successful file version for this path",
                }
            })
            .to_owned()
    };
    let next_step = latest_version_for(Path::new(path), history).map_or_else(
        || "Read the relevant range with read_file to get a file version.".into(),
        |latest| format!(
            "The latest recorded version_id for this path is {latest}. Use its exact source if available, or read the relevant range again."
        ),
    );
    ToolResult::new(
        ToolStatus::Error,
        format!(
            "Use a version_id returned for that path ({path}) by read_file or a successful write. version_id={version_id} {reason}. {next_step}"
        ),
    )
}

fn latest_version_for(path: &Path, history: &[ToolExchange]) -> Option<usize> {
    for (index, entry) in history.iter().enumerate().rev() {
        if entry.invalidates_file_versions() {
            return None;
        }
        if entry
            .file_version()
            .is_some_and(|(observed, _)| Path::new(observed) == path)
        {
            return Some(index + 1);
        }
        if entry.result.status != ToolStatus::Skipped
            && let Effect::Files(changes) = &entry.intent.effect
            && changes.iter().any(|change| {
                Path::new(&change.path) == path
                    && change.before.as_deref() != Some(change.after.as_str())
            })
        {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{FileChange, TextReplacement, ToolIntent};
    use crate::profile::ProfileId;

    const PATH: &str = "src/main.rs";

    fn exchange(call: ToolCall, effect: Effect) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: "fixture".into(),
                batch_id: None,
                call,
                effect,
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, "recorded"),
        }
    }

    fn write(path: &str, before: &str, after: &str) -> ToolExchange {
        exchange(
            ToolCall::WriteFile {
                path: path.into(),
                contents: "updated".into(),
                expected_sha256: Some(before.into()),
            },
            Effect::Files(vec![FileChange {
                path: path.into(),
                before: Some(before.into()),
                after: after.into(),
                preserve_displaced: true,
            }]),
        )
    }

    fn edit(version_id: usize) -> ToolCall {
        ToolCall::EditFile {
            path: PATH.into(),
            version_id,
            edits: vec![TextReplacement {
                old: "old".into(),
                new: "new".into(),
            }],
        }
    }

    #[test]
    fn rejects_a_search_receipt_with_the_actual_last_version_and_accepts_the_correct_retry() {
        let history = [
            exchange(
                ToolCall::Search {
                    query: "status".into(),
                    path: None,
                },
                Effect::ReadOnly,
            ),
            write(PATH, "first", "second"),
            write("src/other.rs", "first", "third"),
        ];
        let profile = ProfileId::DeepSeekFlashMessagesV7;
        let error = bind_file_version(&edit(1), &history, profile.uses_version_id()).unwrap_err();
        assert_eq!(error.status, ToolStatus::Error);
        assert!(error.output.contains("version_id=1 belongs to search"));
        assert!(error.output.contains("version_id for this path is 2"));
        let wrong_file =
            bind_file_version(&edit(3), &history, profile.uses_version_id()).unwrap_err();
        assert!(
            wrong_file
                .output
                .contains("file version for \"src/other.rs\"")
        );
        assert!(wrong_file.output.contains("version_id for this path is 2"));
        let ToolCall::ApplyPatch { edits } =
            bind_file_version(&edit(2), &history, profile.uses_version_id())
                .unwrap()
                .unwrap()
        else {
            panic!("A valid receipt should bind the exact patch");
        };
        assert_eq!(edits[0].expected_sha256, "second");
        assert_eq!(edits[0].old, "old");
    }

    #[test]
    fn unknown_effect_requires_a_fresh_read_and_stale_receipts_keep_existing_rejection() {
        let first = write(PATH, "initial", "first");
        let command = exchange(
            ToolCall::RunCommand {
                argv: vec!["fixture".into()],
            },
            Effect::Command,
        );
        let profile = ProfileId::OpenAiResponsesV2;
        let missing = bind_file_version(
            &edit(999),
            &[first.clone(), command],
            profile.uses_version_id(),
        )
        .unwrap_err();
        assert!(missing.output.contains("has no recorded tool result"));
        assert!(
            missing
                .output
                .contains("Read the relevant range with read_file")
        );
        assert!(!missing.output.contains("latest recorded version_id"));
        let stale = bind_file_version(
            &edit(1),
            &[first, write(PATH, "first", "second")],
            profile.uses_version_id(),
        )
        .unwrap_err();
        assert!(stale.output.contains("updated by a successful write"));
        assert!(stale.output.contains("version_id=2"));
    }

    #[test]
    fn old_equal_hash_receipts_do_not_replace_the_last_changed_version() {
        let history = [
            write(PATH, "initial", "current"),
            write(PATH, "current", "current"),
        ];
        let profile = ProfileId::DeepSeekFlashMessagesV8;
        assert_eq!(history[1].file_version(), None);
        let invalid = bind_file_version(&edit(2), &history, profile.uses_version_id()).unwrap_err();
        assert!(invalid.output.contains("version_id for this path is 1"));
        assert!(bind_file_version(&edit(1), &history, profile.uses_version_id()).is_ok());
    }
}
