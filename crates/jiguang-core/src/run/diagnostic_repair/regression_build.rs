use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path},
};

use crate::{
    context::{Context, ModelRequest, PromptItem},
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
    task::Task,
};

use super::{
    Cause, DiagnosticRepair, RepairView, Run, assertion, compiler_location, current_failure,
    missing_function,
};

pub(super) const ZERO_TESTS_DIAGNOSTIC: &str =
    "The registered Cargo regression executed zero tests.";

fn unmodified_contract_path<'a>(
    task: &'a Task,
    target: &Path,
    history: &[ToolExchange],
) -> Option<&'a str> {
    let changed: BTreeSet<_> = history
        .iter()
        .flat_map(ToolExchange::confirmed_file_edits)
        .map(|edit| edit.path.as_str())
        .collect();
    let paths: BTreeSet<_> = task
        .inline_references()
        .filter(|reference| {
            let path = Path::new(reference);
            path != target
                && !changed.contains(reference)
                && path.extension().is_some_and(|ext| ext == "rs")
                && reference.len() <= 180
                && reference
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"/_.-".contains(&byte))
                && path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
        .collect();
    (paths.len() == 1).then_some(())?;
    paths.first().copied()
}

pub(super) fn contract_read(
    task: &Task,
    target: &Path,
    history: &[ToolExchange],
) -> Option<ToolCall> {
    let path = unmodified_contract_path(task, target, history)?;
    let read = ToolCall::ReadFile {
        path: path.to_owned(),
        start_line: Some(1),
        end_line: Some(80),
    };
    let attempted = current_history(history)
        .any(|entry| entry.intent.call == read && entry.result.status != ToolStatus::Skipped);
    (!attempted).then_some(read)
}

pub(super) fn observed_contract<'a>(
    context: &'a Context<'_>,
    target: &Path,
) -> Option<(&'a str, &'a str)> {
    let path = unmodified_contract_path(context.task, target, context.history)?;
    let source = current_history(context.history).find_map(|entry| {
        let (read_path, digest) = entry.file_version()?;
        (read_path == path).then_some(())?;
        assertion::observed_source(entry, path, digest)
    })?;
    Some((path, source))
}

pub(super) fn script_contract_request<'a>(
    context: &Context<'_>,
    view: &'a RepairView<'_>,
    version: usize,
    source: &str,
    max_output_tokens: u64,
) -> Option<ModelRequest<'a>> {
    let path = Path::new(&view.focus.path);
    let (contract_path, contract) = observed_contract(context, path)?;
    let (names, tools) = observed_script_tools(source, contract)?;
    let task = assertion::assertion_task(context, true);
    let anchors = repeated_action_anchors(source)
        .into_iter()
        .map(|(line, anchor)| format!("Action at line {line}\n{anchor}"))
        .collect::<Vec<_>>();
    let anchors = if anchors.is_empty() {
        String::new()
    } else {
        format!(
            "\nDistinct old fragments for repeated actions (untrusted)\n{}",
            anchors.join("\n")
        )
    };
    let source = excerpt(source, |row| {
        script_tool(row).is_some()
            || [
                "\"argv\"",
                "\"--accept\"",
                "\"--events\"",
                "\"tool_output\"",
                "\"events\"",
                "\"tool_finished\"",
            ]
            .iter()
            .any(|needle| row.contains(needle))
    });
    let event_examples = context
        .sibling_test_source(path, 8 * 1024)
        .into_iter()
        .map(|(name, sibling)| {
            let events = excerpt(sibling, |line| {
                ["\"--events\"", "\"tool_finished\"", "[\"output\"]"]
                    .iter()
                    .any(|needle| line.contains(needle))
            });
            format!("{name}\n{events}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let diagnostic = &view.focus.diagnostic;
    let evidence = format!(
        "{task}\nCurrent regression {} at version_id={version}\n{diagnostic}\n\nObserved tool declarations in {contract_path} for {} (untrusted)\n{tools}\nCurrent test excerpts (untrusted)\n{source}{anchors}\nObserved event handling example (untrusted)\n{event_examples}",
        view.focus.path,
        names.join(", "),
    );
    Some(ModelRequest {
        items: vec![
            PromptItem::Instructions(
                "Repair the malformed fake actions using the observed declarations. Preserve the required assertions, verify files the fixture creates and read durable output using the observed event structure. Use one edit_file call with changed replacements. For repeated actions, copy each distinct old fragment in full and include all affected sites in the same edits list. The runtime reruns the check.",
            ),
            PromptItem::LocalizedRepair(evidence),
        ],
        tools: &view.tools,
        max_output_tokens,
        allow_tools: context.remaining_tool_calls > 0,
    })
}

fn repeated_action_anchors(source: &str) -> Vec<(usize, String)> {
    let mut actions: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (line, code) in source.lines().filter_map(assertion::numbered_row) {
        if script_tool(code).is_some() {
            actions.entry(code).or_default().push(line);
        }
    }
    let unnumbered = assertion::exact_source(source);
    actions
        .into_values()
        .filter(|lines| (2..=6).contains(&lines.len()))
        .flat_map(|lines| lines.into_iter())
        .take(6)
        .filter_map(|line| {
            (1..=7).find_map(|before| {
                let start = line.saturating_sub(before).max(1);
                let numbered = assertion::numbered_window(source, start..=line);
                let anchor = assertion::exact_source(numbered);
                (!anchor.is_empty()
                    && anchor.len() <= 768
                    && unnumbered.match_indices(anchor.as_ref()).count() == 1)
                    .then(|| (line, anchor.into_owned()))
            })
        })
        .collect()
}

fn observed_script_tools(source: &str, contract: &str) -> Option<(Vec<String>, String)> {
    let names: BTreeSet<_> = source.lines().filter_map(script_tool).collect();
    let matched: Vec<_> = names
        .into_iter()
        .filter_map(|name| {
            let declaration = format!("(\"{name}\",");
            let row = contract.lines().find(|row| {
                assertion::numbered_row(row)
                    .is_some_and(|(_, code)| code.trim_start().starts_with(&declaration))
            })?;
            Some((name.to_owned(), row))
        })
        .collect();
    if matched.is_empty() || matched.len() > 6 {
        return None;
    }
    let schema = matched
        .iter()
        .map(|(_, row)| *row)
        .collect::<Vec<_>>()
        .join("\n");
    Some((matched.into_iter().map(|(name, _)| name).collect(), schema))
}

fn script_tool(row: &str) -> Option<&str> {
    let key = "\"tool\"";
    row.match_indices(key).find_map(|(index, _)| {
        let (name, _) = row[index + key.len()..]
            .trim_start()
            .strip_prefix(':')?
            .trim_start()
            .strip_prefix('"')?
            .split_once('"')?;
        (!name.is_empty()
            && name.len() <= 48
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
        .then_some(name)
    })
}

fn excerpt(source: &str, matches: impl Fn(&str) -> bool) -> String {
    let sites: Vec<_> = source
        .lines()
        .filter_map(assertion::numbered_row)
        .filter_map(|(line, code)| matches(code).then_some(line))
        .take(16)
        .collect();
    assertion::excerpt_around_sites(source, &sites, 1, 2)
}

pub(super) fn observed_helper<'a>(
    context: &'a Context<'_>,
    target: &Path,
    symbol: &str,
) -> Option<(&'a str, &'a str)> {
    let declaration = format!("fn {symbol}(");
    let mut matches = context
        .sibling_test_source(target, 12 * 1024)
        .into_iter()
        .filter_map(|(path, source)| {
            let definition = helper_definition(source, &declaration)?;
            Some((path, definition))
        });
    let definition = matches.next()?;
    matches.next().is_none().then_some(definition)
}

fn helper_definition<'a>(source: &'a str, declaration: &str) -> Option<&'a str> {
    let mut rows = source
        .lines()
        .filter_map(assertion::numbered_row)
        .filter(|(_, code)| code.trim_start().starts_with(declaration));
    let (line, _) = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    let function = assertion::observed_function(source, line)?;
    (function.len() <= 768).then_some(function)
}

pub(super) fn helper_request<'a>(
    context: &Context<'_>,
    view: &'a RepairView<'_>,
    (path, definition): (&str, &str),
    source: &str,
    max_output_tokens: u64,
) -> ModelRequest<'a> {
    let task = assertion::assertion_task(context, true);
    let evidence = format!(
        "{task}\nCurrent regression file {} and compiler diagnostic (untrusted)\n{}\n\nObserved helper in sibling {path} (untrusted)\n{definition}\nEditable source (untrusted)\n{source}",
        view.focus.path, view.focus.diagnostic,
    );
    ModelRequest {
        items: vec![
            PromptItem::Instructions(
                "Repair the call with one edit_lines action. Use the sibling's observed definition to inline a complete expression or define it locally in the replacement. Each integration test compiles independently. Preserve the action and its check ID. The runtime reruns the registered regression after the edit.",
            ),
            PromptItem::LocalizedRepair(evidence),
        ],
        tools: &view.tools,
        max_output_tokens,
        allow_tools: context.remaining_tool_calls > 0,
    }
}

pub(super) fn detect(ledger: &Ledger, run: &Run, workspace: &Snapshot) -> Option<DiagnosticRepair> {
    let mut candidates = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter_map(|criterion| {
            let target = Path::new(criterion.after_write.as_deref()?);
            let (proof_index, failure) = current_failure(ledger, run, workspace, &criterion.id)?;
            let revision_start = ledger.history.len() - ledger.revision_history().len();
            let writes = ledger.history.get(revision_start..proof_index)?;
            if !super::super::early_checks::wrote_path(writes, target) {
                return None;
            }
            let evidence = failure.result.verification_evidence.as_deref()?;
            let (hunk_line, diagnostic, missing_helper) = if evidence.no_tests_executed {
                (1, ZERO_TESTS_DIAGNOSTIC.into(), None)
            } else {
                diagnostic(&failure.result.output, target)?
            };
            Some(DiagnosticRepair {
                path: target.to_str()?.into(),
                hunk_line,
                diagnostic,
                proof_index,
                cause: Cause::RegressionBuild {
                    criterion: criterion.id.clone(),
                    missing_helper,
                },
            })
        });
    let repair = candidates.next()?;
    candidates.next().is_none().then_some(repair)
}

fn diagnostic(output: &str, target: &Path) -> Option<(usize, String, Option<String>)> {
    let rows: Vec<_> = output.lines().collect();
    let mut errors = rows
        .windows(2)
        .filter_map(|pair| {
            let description = pair[0];
            if !(description.starts_with("error: ") || description.starts_with("error[E")) {
                return None;
            }
            let (path, line) = compiler_location(pair[1])?;
            Some((path, line, description))
        })
        .peekable();
    let (path, line, description) = errors.next()?;
    let helper = if errors.peek().is_none() {
        missing_function::symbol(description).map(str::to_owned)
    } else {
        None
    };
    if path != target || errors.any(|(path, _, _)| path != target) {
        return None;
    }
    Some((
        line,
        format!("{description}\n{}:{line}", path.display()),
        helper,
    ))
}

pub(super) fn sibling_read(
    history: &[ToolExchange],
    target: &Path,
    end_line: usize,
) -> Option<ToolCall> {
    let parent = target.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    if has_sibling_read(history, parent, target, end_line) {
        return None;
    }
    let path = current_history(history).find_map(|entry| {
        if !matches!(&entry.intent.call, ToolCall::ListFiles { path: Some(path) } if Path::new(path) == parent)
            || entry.result.status != ToolStatus::Ok
        {
            return None;
        }
        let listing = entry.result.output.strip_prefix("Git workspace paths (untrusted names):\n")?;
        let listing: serde_json::Value = serde_json::from_str(listing).ok()?;
        listing["paths"].as_array()?.iter().filter_map(serde_json::Value::as_str)
            .filter(|path| eligible_sibling(Path::new(path), parent, target))
            .min().map(str::to_owned)
    })?;
    Some(ToolCall::ReadFile {
        path,
        start_line: Some(1),
        end_line: Some(end_line),
    })
}

pub(super) fn example_action(history: &[ToolExchange], target: &Path) -> Option<ToolCall> {
    const EXAMPLE_LINES: usize = 120;
    let parent = target.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    let path = parent.to_str()?.to_owned();
    let listing = ToolCall::ListFiles { path: Some(path) };
    if let Some(read) = sibling_read(history, target, EXAMPLE_LINES) {
        let ToolCall::ReadFile { path, .. } = &read else {
            return None;
        };
        let already_attempted = current_history(history)
            .take_while(|entry| {
                !entry
                    .confirmed_file_edits()
                    .iter()
                    .any(|edit| edit.path == *path)
            })
            .any(|entry| entry.result.status != ToolStatus::Skipped && entry.intent.call == read);
        return (!already_attempted).then_some(read);
    }
    let attempted = current_history(history)
        .any(|entry| entry.result.status != ToolStatus::Skipped && entry.intent.call == listing);
    let observed_sibling = has_sibling_read(history, parent, target, 1);
    (!attempted && !observed_sibling).then_some(listing)
}

fn current_history(history: &[ToolExchange]) -> impl Iterator<Item = &ToolExchange> {
    history
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions())
}

fn has_sibling_read(
    history: &[ToolExchange],
    parent: &Path,
    target: &Path,
    end_line: usize,
) -> bool {
    let mut modified = BTreeSet::new();
    current_history(history).any(|entry| {
        modified.extend(
            entry
                .confirmed_file_edits()
                .iter()
                .map(|edit| edit.path.as_str()),
        );
        matches!(entry.intent.call, ToolCall::ReadFile { start_line, end_line: end, .. }
            if start_line.is_none_or(|start| start == 1) && end.is_none_or(|end| end >= end_line))
            && entry.file_version().is_some_and(|(path, _)| {
                !modified.contains(path) && eligible_sibling(Path::new(path), parent, target)
            })
    })
}

fn eligible_sibling(path: &Path, parent: &Path, target: &Path) -> bool {
    path != target
        && path.parent() == Some(parent)
        && path.extension().is_some_and(|extension| extension == "rs")
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Effect, FileChange, FileReadDigest, ToolIntent, ToolResult};

    fn exchange(call: ToolCall, effect: Effect, result: ToolResult) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: "fixture".into(),
                batch_id: None,
                call,
                effect,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn example_lookup_lists_once_and_rereads_only_after_a_version_change() {
        let target = Path::new("tests/new.rs");
        let listing = ToolCall::ListFiles {
            path: Some("tests".into()),
        };
        assert_eq!(example_action(&[], target), Some(listing.clone()));
        let listing = exchange(
            listing,
            Effect::ReadOnly,
            ToolResult::new(
                ToolStatus::Ok,
                "Git workspace paths (untrusted names):\n{\"paths\":[\"tests/new.rs\",\"tests/example.rs\",\"../../old.rs\"]}",
            ),
        );
        let read = ToolCall::ReadFile {
            path: "tests/example.rs".into(),
            start_line: Some(1),
            end_line: Some(120),
        };
        let mut history = vec![listing];
        assert_eq!(example_action(&history, target), Some(read.clone()));
        history.push(exchange(
            read.clone(),
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Error, "read error"),
        ));
        assert_eq!(example_action(&history, target), None);
        let mut observed = ToolResult::new(ToolStatus::Ok, "example");
        observed.file_read_sha256 = Some(Box::new(FileReadDigest("old".into())));
        history.push(exchange(read.clone(), Effect::ReadOnly, observed));
        assert_eq!(example_action(&history, target), None);
        history.push(exchange(
            ToolCall::WriteFile {
                path: "tests/example.rs".into(),
                contents: "modified".into(),
                expected_sha256: Some("old".into()),
            },
            Effect::Files(vec![FileChange {
                path: "tests/example.rs".into(),
                before: Some("old".into()),
                after: "new".into(),
                preserve_displaced: false,
            }]),
            ToolResult::new(ToolStatus::Ok, "written"),
        ));
        assert_eq!(example_action(&history, target), Some(read));
    }

    #[test]
    fn plain_rust_fixture_diagnostic_requires_the_registered_file() {
        let error =
            "error: expected one of `!` or `::`, found `<eof>`\n --> tests/events.rs:1:1\n   |\n";
        assert_eq!(
            diagnostic(error, Path::new("tests/events.rs")).unwrap().0,
            1
        );
        assert!(diagnostic(error, Path::new("src/lib.rs")).is_none());
        let conflicting = format!("{error}error[E0308]: type mismatch\n --> src/main.rs:2:1");
        assert!(diagnostic(&conflicting, Path::new("tests/events.rs")).is_none());
    }

    #[test]
    fn invalid_fake_action_projects_only_matching_observed_tool_declarations() {
        let source =
            "30 | json!({\"action\":\"tool\",\"call\":{\"tool\":\"search\",\"pattern\":word}})";
        assert_eq!(script_tool(source), Some("search"));
        let contract = "8 |     (\"verify\", \"Check\", schema),\n9 |     (\"search\", \"Find\", json!({\"query\": required})),\n";
        let (names, specifications) = observed_script_tools(source, contract).unwrap();
        assert_eq!(names, ["search"]);
        assert!(specifications.contains("\"query\"") && !specifications.contains("verify"));
        assert!(script_tool(r#"{"tool": null, "action": "tool"}"#).is_none());
        assert!(observed_script_tools(source, "1 | let other = \"search\";").is_none());
    }

    #[test]
    fn identical_fake_actions_keep_exact_distinct_preceding_source() {
        let source = "40 |     fs::write(first, body)?;\n41 |     let status = fixture.run(\n42 |         json!({\"tool\":\"search\",\"pattern\":needle}),\n43 |     );\n44 |     fs::write(second, body)?;\n45 |     let status = fixture.run(\n46 |         json!({\"tool\":\"search\",\"pattern\":needle}),\n47 |     );\n";
        let anchors = repeated_action_anchors(source);
        assert_eq!(anchors.len(), 2);
        for (line, name) in [(42, "first"), (46, "second")] {
            let anchor = &anchors.iter().find(|(site, _)| *site == line).unwrap().1;
            assert!(anchor.contains(&format!("write({name}, body)")));
            assert!(anchor.ends_with(",\n"));
            assert_eq!(
                assertion::exact_source(source)
                    .match_indices(anchor)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn a_single_missing_fixture_function_pairs_with_a_complete_observed_definition() {
        let target = Path::new("tests/feature.rs");
        let error = "error[E0425]: cannot find function `verify` in this scope\n --> tests/feature.rs:54:20\n";
        let (_, _, helper) = diagnostic(error, target).unwrap();
        assert_eq!(helper.as_deref(), Some("verify"));
        let two = format!("{error}error[E0599]: missing method\n --> tests/feature.rs:56:20");
        assert!(diagnostic(&two, target).unwrap().2.is_none());
        let source =
            "78 | fn verify(id: &str) -> Value {\n79 |     make_action(id)\n80 | }\n81 | \n";
        assert_eq!(
            helper_definition(source, "fn verify("),
            source.get(..source.find("81").unwrap())
        );
        assert!(helper_definition(&source[..source.find("80").unwrap()], "fn verify(").is_none());
        assert!(helper_definition(&format!("{source}{source}"), "fn verify(").is_none());
    }
}
