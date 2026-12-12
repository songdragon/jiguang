use std::{collections::BTreeSet, path::Path};

use crate::{
    context::{SourceCoverage, requested_tool_descriptions, unseen_read_range},
    event::Ledger,
    ports::{Effect, Snapshot, ToolCall, ToolExchange, ToolStatus},
    profile::ProfileId,
    task::{AcceptanceCriterion, Task},
};

use super::{
    Run,
    delivery::{DeliveryBudget, is_discovery},
    diagnostic_repair::{assertion, compiler_site, current_failure},
};

pub(super) use crate::completion::wrote_path;

/// Preserve the existing diagnostic shortcuts for recorded legacy profiles.
pub(super) fn legacy_delivery_action(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
    delivery: Option<&DeliveryBudget<'_>>,
    near_delivery: bool,
    preserves_prefix: bool,
) -> Option<ToolCall> {
    let remaining_tools = run.budget.tools.saturating_sub(ledger.run_tools);
    requested_baseline_check(ledger, run, workspace, remaining_tools, delivery)
        .or_else(|| compile_after_failed_behavior(ledger, run, workspace, missing))
        .or_else(|| {
            (!preserves_prefix)
                .then(|| cli_contract_observation(ledger, run, workspace, delivery))
                .flatten()
        })
        .or_else(|| behavior_after_preflight(ledger, run, workspace, missing))
        .or_else(|| quality_after_test_failure(ledger, run, workspace, missing))
        .or_else(|| quality_after_verified_behavior(ledger, run, missing, delivery))
        .or_else(|| {
            near_delivery
                .then(|| delivery_recheck(ledger, run, workspace, missing, delivery))
                .flatten()
        })
        .or_else(|| {
            (!preserves_prefix)
                .then(|| prewrite_search_action(ledger, run, workspace, delivery))
                .flatten()
        })
}

pub(super) fn requested_baseline_check(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    remaining_tools: u64,
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if run.resumed_from.is_some()
        || ledger.run_attempts != 0
        || !ledger.revision_history().is_empty()
        || ledger.recovery_start.is_some()
        || workspace != &run.baseline
        || remaining_tools <= ledger.task.acceptance_criteria.len() as u64 + 1
        || delivery.is_some_and(|plan| !plan.can_inspect_before_edit())
    {
        return None;
    }
    requested_baseline_criterion(&ledger.task).map(|check| ToolCall::Verify {
        criterion_id: check.id.clone(),
    })
}

fn requested_baseline_criterion(task: &Task) -> Option<&AcceptanceCriterion> {
    let goal = task
        .goal_without_registered_commands()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut requests = goal.split(". ").filter_map(|sentence| {
        let phrase = sentence
            .strip_prefix("Reproduce with the registered ")
            .or_else(|| sentence.strip_prefix("Run the registered "))?;
        let (id, after) = phrase.split_once(" check before editing")?;
        (after.is_empty() || after.starts_with([',', '.', ';']))
            .then(|| task.criterion(id.trim_matches('`')))
            .flatten()
    });
    let requested = requests.next()?;
    (requests.next().is_none() && requested.after_write.is_none()).then_some(requested)
}

pub(super) fn continue_baseline_discovery(ledger: &Ledger, run: &Run) -> bool {
    let Some(entry) = ledger.history.last() else {
        return false;
    };
    let ToolCall::Verify { criterion_id } = &entry.intent.call else {
        return false;
    };
    let Some(check) = ledger.task.criterion(criterion_id) else {
        return false;
    };
    check.after_write.is_none()
        && entry
            .failed_verification(check, run.task_revision)
            .is_some_and(|proof| proof.before == run.baseline)
        && ledger.pending_batch.as_ref().is_some_and(|batch| {
            batch.calls[batch.next..]
                .iter()
                .all(|planned| is_discovery(&planned.call))
        })
}

pub(super) fn prewrite_search_action(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if !run.profile.uses_diagnostic_prewrite()
        || ledger.recovery_start.is_some()
        || workspace != &run.baseline
    {
        return None;
    }
    let delivery = delivery.filter(|plan| plan.can_inspect_before_edit())?;
    let (failure_index, failure) = current_failure(ledger, run, workspace, "behavior")?;
    let discovery = &ledger.history[failure_index + 1..];
    if discovery.iter().any(ToolExchange::may_change_workspace) {
        return None;
    }
    if let Some(action) = requested_tool_source(discovery, &ledger.task, delivery) {
        return Some(action);
    }
    if discovery.iter().any(|entry| {
        matches!(&entry.intent.call, ToolCall::ReadFile { path, .. }
            if ledger.task.names_path(Path::new(path)))
    }) {
        return diagnostic_callee(discovery, &ledger.task, failure, delivery);
    }
    let observations: Vec<_> = discovery
        .iter()
        .filter_map(|entry| source_search(entry, &ledger.task))
        .collect();
    observations
        .iter()
        .find_map(SearchObservation::focused_read)
        .or_else(|| refine_source_search(discovery, &observations, delivery))
}

fn requested_tool_source(
    history: &[ToolExchange],
    task: &Task,
    delivery: &DeliveryBudget<'_>,
) -> Option<ToolCall> {
    let mut tools = requested_tool_descriptions(task.goal_without_registered_commands());
    let tool = tools.next().filter(|name| is_rust_identifier(name))?;
    if tools.any(|other| other != tool) {
        return None;
    }
    let mut declarations = history
        .iter()
        .filter_map(|entry| source_search(entry, task))
        .flat_map(|observation| observation.locations)
        .filter(|hit| hit.path.ends_with(".rs") && identifies_function(hit.source, tool));
    if let Some(found) = declarations.next() {
        return declarations
            .all(|other| other.path == found.path && other.line == found.line)
            .then(|| unread_definition(history, &found))
            .flatten();
    }
    let search = ToolCall::Search {
        query: format!("fn {tool}"),
        path: Some(named_source_scope(task)?),
    };
    (delivery.can_use_discovery_slots_before_edit(2)
        && !history.iter().any(|entry| entry.intent.call == search))
    .then_some(search)
}

fn identifies_function(source: &str, name: &str) -> bool {
    let Some((qualifiers, declaration)) = source.trim_start().split_once("fn ") else {
        return false;
    };
    qualifiers.split_ascii_whitespace().all(|word| {
        matches!(
            word,
            "pub" | "pub(crate)" | "pub(super)" | "async" | "unsafe" | "const"
        )
    }) && declaration
        .strip_prefix(name)
        .is_some_and(|tail| tail.trim_start().starts_with(['(', '<']))
}

fn named_source_scope(task: &Task) -> Option<String> {
    let paths = task.named_files();
    let mut paths = paths.iter().filter(|path| {
        path.ends_with(".rs")
            && !task
                .acceptance_criteria
                .iter()
                .any(|check| check.after_write.as_ref() == Some(path))
    });
    let mut scope = Path::new(paths.next()?);
    for path in paths {
        while !Path::new(path).starts_with(scope) {
            scope = scope.parent()?;
        }
    }
    scope
        .to_str()
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

fn unread_definition(history: &[ToolExchange], found: &SourceLocation<'_>) -> Option<ToolCall> {
    let (start, end) = unseen_read_range(
        history,
        found.path,
        found.line.saturating_sub(4).max(1),
        found.line.saturating_add(72),
        77,
    )?;
    let read = ToolCall::ReadFile {
        path: found.path.to_owned(),
        start_line: Some(start),
        end_line: Some(end),
    };
    (!history.iter().any(|entry| entry.intent.call == read)).then_some(read)
}

pub(super) fn cli_contract_observation(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if !run.profile.uses_cli_contract()
        || ledger.recovery_start.is_some()
        || !delivery.is_some_and(DeliveryBudget::can_inspect_before_edit)
    {
        return None;
    }
    let (proof_index, failure) = current_failure(ledger, run, workspace, "behavior")?;
    let revision_start = ledger.history.len() - ledger.revision_history().len();
    let prior_history = ledger.history.get(revision_start..proof_index)?;
    let unchanged_baseline =
        workspace == &run.baseline && !prior_history.iter().any(ToolExchange::may_change_workspace);
    let last_edit = prior_history
        .iter()
        .rposition(|entry| entry.confirmed_single_file_edit().is_some());
    let history_start = match last_edit {
        Some(edit) => revision_start + edit + 1,
        None if unchanged_baseline => proof_index + 1,
        None => return None,
    };
    let search = cli_contract_search(&ledger.task, &failure.result.output)?;
    let history = if run.profile == ProfileId::DeepSeekFlashMessagesV19 && last_edit.is_some() {
        ledger.revision_history()
    } else {
        &ledger.history[history_start..]
    };
    let edited_dependency = last_edit
        .filter(|_| run.profile == ProfileId::BaselineV1)
        .and_then(|index| prior_history[index].confirmed_single_file_edit())
        .map(|change| change.path.as_str());
    if let Some((_, observation)) = cli_search_receipt(history, &search) {
        let observation = source_search(observation, &ledger.task)?;
        return observation
            .declaration_read(history)
            .or_else(|| observation.dispatch_read(history))
            .or_else(|| observation.dispatch_callee_read(history, &ledger.task))
            .or_else(|| {
                (run.profile.stages_cli_dependency()
                    && (unchanged_baseline || edited_dependency.is_some()))
                .then(|| cli_dependency_file_read(&ledger.task, history, edited_dependency))
                .flatten()
            })
            .or_else(|| cli_definition_read(&ledger.task, history))
            .or_else(|| {
                run.profile
                    .stages_cli_dependency()
                    .then(|| {
                        cli_dependency_search(
                            &ledger.task,
                            history,
                            &observation,
                            &failure.result.output,
                        )
                    })
                    .flatten()
            });
    }
    Some(search)
}

pub(crate) const CLI_DEPENDENCY_LINES: usize = 180;

fn cli_dependency_file_read(
    task: &Task,
    history: &[ToolExchange],
    edited_dependency: Option<&str>,
) -> Option<ToolCall> {
    let location = cli_definition(task, history)?;
    if edited_dependency.is_some_and(|path| path != location.path) {
        return None;
    }
    let read = ToolCall::ReadFile {
        path: location.path.to_owned(),
        start_line: Some(1),
        end_line: Some(CLI_DEPENDENCY_LINES),
    };
    (!history[path_history_start(history, Path::new(location.path))..]
        .iter()
        .any(|entry| entry.intent.call == read))
    .then_some(read)
}

fn cli_dependency_search(
    task: &Task,
    history: &[ToolExchange],
    observation: &SearchObservation<'_>,
    diagnostic: &str,
) -> Option<ToolCall> {
    let ToolCall::ReadFile { path: dispatch, .. } = observation.dispatch_read(&[])? else {
        return None;
    };
    let directory = Path::new(&dispatch).parent()?;
    let files = task.named_files();
    let mut dependencies = files.iter().filter(|path| {
        path.ends_with(".rs")
            && !Path::new(path).starts_with(directory)
            && !task
                .acceptance_criteria
                .iter()
                .any(|check| check.after_write.as_ref() == Some(path))
    });
    let dependency = dependencies.next()?;
    if dependencies.next().is_some() {
        return None;
    }
    let facts = cli_contract_sources(task, history, diagnostic)?;
    let source = cli_callee_source(
        task,
        facts["source"].as_array()?,
        Path::new(&dispatch),
        observation.query,
    )?;
    let method = cli_rows(source).find_map(|code| {
        let (_, call) = code.strip_prefix("for ")?.split_once(" in ")?;
        let (receiver, member) = call.split_once('.')?;
        let (method, _) = member.split_once('(')?;
        (is_rust_identifier(receiver) && is_rust_identifier(method)).then_some(method)
    })?;
    let search = ToolCall::Search {
        query: format!("fn {method}("),
        path: Some(dependency.clone()),
    };
    cli_search_receipt(history, &search)
        .is_none()
        .then_some(search)
}

pub(super) fn named_definition_search(task: &Task, call: &ToolCall) -> bool {
    let ToolCall::Search {
        query,
        path: Some(path),
    } = call
    else {
        return false;
    };
    path.ends_with(".rs")
        && Path::new(path)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        && task.names_path(Path::new(path))
        && query
            .strip_prefix("fn ")
            .and_then(|name| name.strip_suffix('('))
            .is_some_and(is_rust_identifier)
}

fn cli_definition<'a>(task: &Task, history: &'a [ToolExchange]) -> Option<SourceLocation<'a>> {
    history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| named_definition_search(task, &entry.intent.call))
        .find_map(|(index, entry)| {
            let ToolCall::Search {
                path: Some(path), ..
            } = &entry.intent.call
            else {
                return None;
            };
            if index < path_history_start(history, Path::new(path)) {
                return None;
            }
            let mut locations = source_search(entry, task)?.locations.into_iter();
            let location = locations.next()?;
            locations.next().is_none().then_some(location)
        })
}

fn cli_definition_read(task: &Task, history: &[ToolExchange]) -> Option<ToolCall> {
    let location = cli_definition(task, history)?;
    let start = location.line.saturating_sub(3).max(1);
    let (_, end) = crate::context::unseen_read_range(
        history,
        location.path,
        start,
        location.line.saturating_add(40),
        44,
    )?;
    // Preserve a complete range around the declaration. Prior partial reads can no longer
    // help if only a later fragment is carried into the scoped request.
    let read = ToolCall::ReadFile {
        path: location.path.to_owned(),
        start_line: Some(start),
        end_line: Some(end),
    };
    (!history[path_history_start(history, Path::new(location.path))..]
        .iter()
        .any(|entry| entry.intent.call == read))
    .then_some(read)
}

fn diagnostic_callee(
    history: &[ToolExchange],
    task: &Task,
    failure: &ToolExchange,
    delivery: &DeliveryBudget<'_>,
) -> Option<ToolCall> {
    let diagnostic = failure
        .result
        .output
        .lines()
        .last()?
        .strip_prefix("AssertionError: ")?;
    let (path, name) = history.iter().rev().find_map(|entry| {
        let (path, digest) = entry.file_version()?;
        if !path.ends_with(".rs") || !task.names_path(Path::new(path)) {
            return None;
        }
        let source = assertion::observed_source(entry, path, digest)?;
        Some((path, unique_callee(source, diagnostic)?))
    })?;
    let search = ToolCall::Search {
        query: format!("fn {name}("),
        path: Some(path.to_owned()),
    };
    if let Some(entry) = history.iter().find(|entry| entry.intent.call == search) {
        let observation = source_search(entry, task)?;
        let [found] = observation.locations.as_slice() else {
            return None;
        };
        let (start, end) = crate::context::unseen_read_range(
            history,
            path,
            found.line.saturating_sub(2).max(1),
            found.line.saturating_add(20),
            23,
        )?;
        let read = ToolCall::ReadFile {
            path: path.to_owned(),
            start_line: Some(start),
            end_line: Some(end),
        };
        return (!history.iter().any(|entry| entry.intent.call == read)).then_some(read);
    }
    delivery
        .can_use_discovery_slots_before_edit(2)
        .then_some(search)
}

fn unique_callee<'a>(source: &'a str, diagnostic: &str) -> Option<&'a str> {
    let words: BTreeSet<_> = diagnostic
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .collect();
    let candidates: BTreeSet<_> = source
        .lines()
        .filter_map(assertion::numbered_row)
        .filter(|(_, code)| !code.trim_start().starts_with("//"))
        .flat_map(|(_, code)| {
            code.match_indices('(').filter_map(|(offset, _)| {
                let prefix = code[..offset].trim_end();
                let name = prefix
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()?;
                let qualifier = prefix.strip_suffix(name)?;
                (words.contains(name)
                    && is_rust_identifier(name)
                    && !qualifier.ends_with(['.', ':'])
                    && qualifier.split_ascii_whitespace().next_back() != Some("fn"))
                .then_some(name)
            })
        })
        .collect();
    (candidates.len() == 1)
        .then(|| candidates.first().copied())
        .flatten()
}

pub(super) fn cli_contract_search(task: &Task, diagnostic: &str) -> Option<ToolCall> {
    let directory = named_cli_directory(task)?;
    let query = if let Some(query) = rejected_cli_declaration(diagnostic) {
        query
    } else {
        let (path, pattern) = compiler_site::missing_pattern_site(diagnostic)?;
        if path.parent() != Some(Path::new(directory)) || !task.names_path(path) {
            return None;
        }
        pattern.to_owned()
    };
    Some(ToolCall::Search {
        query,
        path: Some(directory.into()),
    })
}

pub(crate) fn cli_contract_sources(
    task: &Task,
    history: &[ToolExchange],
    diagnostic: &str,
) -> Option<serde_json::Value> {
    let search = cli_contract_search(task, diagnostic)?;
    let (index, search) = cli_search_receipt(history, &search)?;
    let relevant = &history[index + 1..];
    let observation = source_search(search, task)?;
    let definition = cli_definition(task, relevant);
    let is_definition = |entry: &ToolExchange| {
        definition
            .as_ref()
            .is_some_and(|site| site.appears_in(entry))
    };
    let locations = [
        observation.declaration_read(&[]),
        observation.dispatch_read(&[]),
    ];
    let entry_sites = [
        observation.unique_location(|code| code == observation.query),
        observation.unique_location(|code| dispatch_variant(code, observation.query)),
    ];
    let stable_start = history[..index]
        .iter()
        .rposition(ToolExchange::may_change_workspace)
        .map_or(0, |index| index + 1);
    let evidence = |(index, entry): (usize, &ToolExchange), site: Option<&SourceLocation<'_>>| {
        let (path, _) = entry.file_version()?;
        let (_, source) = entry.result.output.split_once('\n')?;
        let source = if let Some(site) = site {
            let trailing = if is_definition(entry) { 6 } else { 0 };
            cli_source_excerpt(source, site.line, site.source, trailing)
        } else {
            source.lines().take(40).collect::<Vec<_>>().join("\n")
        };
        Some(serde_json::json!({
            "path": path,
            "version_id": index + 1,
            "untrusted_source": source,
        }))
    };
    let stable_reads = history.iter().enumerate().skip(stable_start).rev();
    let mut sources: Vec<_> = entry_sites
        .into_iter()
        .flatten()
        .filter_map(|site| {
            let read =
                current_path_reads(history, site.path).find(|(_, entry)| site.appears_in(entry))?;
            evidence(read, Some(site))
        })
        .collect();
    if sources.is_empty() {
        return None;
    }
    sources.extend(definition.as_ref().and_then(|site| {
        let read =
            current_path_reads(history, site.path).find(|(_, entry)| site.appears_in(entry))?;
        evidence(read, Some(site))
    }));
    sources.extend(
        stable_reads
            .filter(|(index, entry)| {
                entry.file_version().is_some_and(|(path, _)| {
                    !is_definition(entry)
                        && task.names_path(Path::new(path))
                        && !observation.locations.iter().any(|site| site.path == path)
                        && current_path_reads(history, path).any(|(current, _)| current == *index)
                })
            })
            .filter_map(|read| evidence(read, None))
            .take(2),
    );
    if let Some(recent) = latest_cli_detail(task, history, index + 1, &locations, &sources) {
        sources.push(recent);
    }
    let missing_cli_argument = rejected_cli_declaration(diagnostic).is_some();
    let dependency_caller = missing_cli_argument
        .then(|| cli_dependency_caller(task, &sources, &observation, definition.as_ref()))
        .flatten();
    let ready = if missing_cli_argument {
        dependency_caller.is_some()
    } else {
        compiler_site::missing_pattern_site(diagnostic)
            .and_then(|(path, variant)| cli_callee_source(task, &sources, path, variant))
            .is_some()
    };
    let dependency = definition.filter(|_| missing_cli_argument && ready);
    let dependency_method = dependency
        .as_ref()
        .and_then(|site| added_public_method(history, site.path));
    let mut facts = serde_json::json!({
        "failure": diagnostic, "ready_to_edit": ready,
        "missing_cli_argument": missing_cli_argument,
        "observed_dependency": dependency.as_ref().map(|site| site.path),
        "dependency_method": dependency_method,
        "dependency_caller": dependency_caller.filter(|_| dependency_method.is_none()),
    });
    if let (Some(site), Some(_)) = (&dependency, &dependency_method) {
        trim_cli_wiring_sources(&mut sources, &observation, site);
    }
    facts["source"] = serde_json::json!(sources);
    Some(facts)
}

fn cli_search_receipt<'a>(
    history: &'a [ToolExchange],
    search: &ToolCall,
) -> Option<(usize, &'a ToolExchange)> {
    let ToolCall::Search {
        path: Some(path), ..
    } = search
    else {
        return None;
    };
    let first = path_history_start(history, Path::new(path));
    history[first..]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, entry)| entry.intent.call == *search)
        .map(|(index, entry)| (index + first, entry))
}

fn path_history_start(history: &[ToolExchange], scope: &Path) -> usize {
    history.iter().rposition(|entry| {
        entry.invalidates_file_versions()
            || (entry.result.status != ToolStatus::Skipped
                && matches!(&entry.intent.effect, Effect::Files(changes) if changes.iter().any(|change|
                    Path::new(&change.path).starts_with(scope)
                        && change.before.as_deref() != Some(change.after.as_str()))))
    }).map_or(0, |index| index + 1)
}

fn current_path_reads<'a>(
    history: &'a [ToolExchange],
    path: &'a str,
) -> impl Iterator<Item = (usize, &'a ToolExchange)> + 'a {
    let first = path_history_start(history, Path::new(path));
    let mut digest = None;
    history[first..]
        .iter()
        .enumerate()
        .rev()
        .filter_map(move |(index, entry)| {
            let (observed, version) = entry.file_version()?;
            (observed == path && *digest.get_or_insert(version) == version)
                .then_some((first + index, entry))
        })
}

fn trim_cli_wiring_sources(
    sources: &mut [serde_json::Value],
    observation: &SearchObservation<'_>,
    dependency: &SourceLocation<'_>,
) {
    let Some((method, _)) = dependency
        .source
        .split_once("fn ")
        .and_then(|(_, rest)| rest.split_once('('))
    else {
        return;
    };
    let invocation = format!(".{method}(");
    for item in sources {
        let (Some(path), Some(source)) = (item["path"].as_str(), item["untrusted_source"].as_str())
        else {
            continue;
        };
        if path == dependency.path {
            continue;
        }
        if let Some(site) = observation.locations.iter().find(|site| site.path == path) {
            item["untrusted_source"] =
                serde_json::json!(assertion::numbered_window(source, site.line..=usize::MAX));
            continue;
        }
        let numbered: Vec<_> = source.lines().filter_map(assertion::numbered_row).collect();
        let Some((call, _)) = numbered.iter().find(|(_, code)| code.contains(&invocation)) else {
            continue;
        };
        let Some((start, _)) = numbered
            .iter()
            .rev()
            .find(|(line, code)| line <= call && code.contains("fn "))
        else {
            continue;
        };
        let end = call.saturating_add(11);
        item["untrusted_source"] =
            serde_json::json!(assertion::numbered_window(source, *start..=end));
    }
}

fn added_public_method(history: &[ToolExchange], path: &str) -> Option<serde_json::Value> {
    let (edit_index, edit) = assertion::latest_file_edit(history, path)?;
    let change = edit
        .confirmed_single_file_edit()
        .filter(|change| change.path == path)?;
    let replacements: Vec<_> = match &edit.intent.call {
        ToolCall::EditFile { edits, .. } => {
            edits.iter().map(|edit| (&edit.old, &edit.new)).collect()
        }
        ToolCall::ApplyPatch { edits } => edits.iter().map(|edit| (&edit.old, &edit.new)).collect(),
        _ => return None,
    };
    let mut declarations = replacements.into_iter().flat_map(|(old, new)| {
        new.lines().map(str::trim).filter(|line| {
            line.starts_with("pub fn ") && !old.lines().any(|old| old.trim() == *line)
        })
    });
    let declaration = declarations.next()?;
    if declarations.next().is_some() {
        return None;
    }
    let after_edit = edit_index + 1;
    let (index, signature) =
        assertion::current_source_observations(&history[after_edit..], path, &change.after)
            .find_map(|(index, source)| {
                Some((
                    index + after_edit,
                    observed_public_signature(source, declaration)?,
                ))
            })?;
    Some(serde_json::json!({"path": path, "version_id": index + 1, "signature": signature}))
}

pub(super) fn added_public_dependency(
    task: &Task,
    history: &[ToolExchange],
    caller: &str,
) -> Option<serde_json::Value> {
    let mut methods = task
        .named_files()
        .into_iter()
        .filter(|path| path != caller)
        .filter_map(|path| added_public_method(history, &path));
    let method = methods.next()?;
    methods.next().is_none().then(|| {
        serde_json::json!({
            "path": method["path"],
            "signature": method["signature"],
        })
    })
}

fn observed_public_signature(source: &str, declaration: &str) -> Option<String> {
    let mut lines = source.lines().filter_map(assertion::numbered_row);
    let (first, header) = lines.find(|(_, code)| code.trim() == declaration)?;
    let mut signature = header.trim().to_owned();
    for (expected, (actual, row)) in ((first + 1)..=first + 10).zip(lines) {
        if signature.ends_with('{') {
            break;
        }
        if expected != actual {
            return None;
        }
        signature.push('\n');
        signature.push_str(row.trim_end());
    }
    (signature.ends_with('{') && signature.len() <= 640).then_some(signature)
}

fn cli_dependency_caller<'a>(
    task: &Task,
    sources: &'a [serde_json::Value],
    observation: &SearchObservation<'_>,
    definition: Option<&SourceLocation<'_>>,
) -> Option<&'a str> {
    let ToolCall::ReadFile { path, .. } = observation.dispatch_read(&[])? else {
        return None;
    };
    let definition = definition?;
    let callee = cli_callee_source(task, sources, Path::new(&path), observation.query)?;
    let (_, declaration) = definition.source.split_once("fn ")?;
    let (method, _) = declaration.split_once('(')?;
    let invocation = format!(".{method}(");
    (cli_rows(callee).any(|code| code.contains(&invocation) && !code.starts_with("//"))
        && sources.iter().any(|source| {
            source["path"] == definition.path
                && source["untrusted_source"].as_str().is_some_and(|text| {
                    let mut body = text
                        .lines()
                        .filter_map(assertion::numbered_row)
                        .skip_while(|(line, _)| *line < definition.line);
                    let Some((line, signature)) = body.next() else {
                        return false;
                    };
                    let indentation = signature.len() - signature.trim_start().len();
                    line == definition.line
                        && signature.trim() == definition.source.trim()
                        && (signature.trim_end().ends_with('}')
                            || body.any(|(_, code)| {
                                code.trim() == "}"
                                    && code.len() - code.trim_start().len() == indentation
                            }))
                })
        }))
    .then_some(callee)
}

fn cli_callee_source<'a>(
    task: &Task,
    sources: &'a [serde_json::Value],
    dispatch_path: &Path,
    variant: &str,
) -> Option<&'a str> {
    let decoded: Vec<_> = sources
        .iter()
        .filter_map(|source| {
            Some((
                Path::new(source["path"].as_str()?),
                source["untrusted_source"].as_str()?,
            ))
        })
        .collect();
    let declared = decoded
        .iter()
        .any(|(_, source)| cli_rows(source).any(|code| code == variant));
    if !declared {
        return None;
    }
    let directory = dispatch_path.parent()?;
    let targets: BTreeSet<_> = decoded
        .iter()
        .filter(|(path, _)| *path == dispatch_path)
        .flat_map(|(_, source)| {
            cli_rows(source)
                .skip_while(|code| !dispatch_variant(code, variant))
                .skip(1)
                .take(25)
                .take_while(|code| !matches!(*code, "}" | "},"))
                .filter_map(dispatch_call)
        })
        .filter_map(|(module, function)| {
            let path = directory.join(format!("{module}.rs"));
            task.names_path(&path).then_some((path, function))
        })
        .collect();
    let mut targets = targets.iter();
    let (path, function) = targets.next()?;
    if targets.next().is_some() {
        return None;
    }
    decoded.iter().find_map(|(read_path, source)| {
        (*read_path == path
            && cli_rows(source).any(|code| {
                code.split_once("fn ")
                    .and_then(|(_, name)| name.split_once('('))
                    .is_some_and(|(name, _)| name == *function)
            }))
        .then_some(*source)
    })
}

fn cli_rows(source: &str) -> impl Iterator<Item = &str> {
    source
        .lines()
        .filter_map(assertion::numbered_row)
        .map(|(_, code)| code.trim())
}

fn dispatch_call(code: &str) -> Option<(&str, &str)> {
    let (module, call) = code.split_once("::")?;
    let (function, _) = call.split_once('(')?;
    (is_rust_identifier(module) && is_rust_identifier(function)).then_some((module, function))
}

fn latest_cli_detail(
    task: &Task,
    history: &[ToolExchange],
    first_index: usize,
    prepared: &[Option<ToolCall>],
    sources: &[serde_json::Value],
) -> Option<serde_json::Value> {
    let mut shown = SourceCoverage::default();
    for entry in sources {
        if let (Some(path), Some(source)) =
            (entry["path"].as_str(), entry["untrusted_source"].as_str())
        {
            shown.record(path, source);
        }
    }
    history
        .iter()
        .enumerate()
        .skip(first_index)
        .rev()
        .find_map(|(index, entry)| {
            if prepared
                .iter()
                .flatten()
                .any(|call| *call == entry.intent.call)
            {
                return None;
            }
            let (path, _) = entry.file_version()?;
            if !task.names_path(Path::new(path))
                || Path::new(path).extension()? != "rs"
                || !current_path_reads(history, path).any(|(current, _)| current == index)
            {
                return None;
            }
            let (_, source) = entry.result.output.split_once('\n')?;
            let detail = new_cli_source(path, source, &shown)?;
            Some(serde_json::json!({
                "path": path, "version_id": index + 1, "untrusted_source": detail,
            }))
        })
}

fn new_cli_source<'a>(path: &str, source: &'a str, shown: &SourceCoverage) -> Option<&'a str> {
    let mut offset = 0;
    for row in source.split_inclusive('\n') {
        if let Some((number, _)) = assertion::numbered_row(row)
            && !shown.contains_range(path, number, number)
        {
            let start = source[..offset]
                .rmatch_indices('\n')
                .nth(4)
                .map_or(0, |(index, _)| index + 1);
            let window = &source[start..];
            let limit = window.len().min(3600);
            let end = window.as_bytes()[..limit]
                .iter()
                .rposition(|byte| *byte == b'\n')?
                + 1;
            return (start + end >= offset + row.len()).then_some(&window[..end]);
        }
        offset += row.len();
    }
    None
}

fn cli_source_excerpt(source: &str, line: usize, header: &str, trailing: usize) -> String {
    let indentation = header.len() - header.trim_start().len();
    let start = line.saturating_sub(3);
    let mut end = line.saturating_add(40);
    let mut excerpt = Vec::new();
    for row in source.lines() {
        let Some((number, code)) = assertion::numbered_row(row) else {
            continue;
        };
        if number < start {
            continue;
        }
        if number > end {
            break;
        }
        excerpt.push(row);
        if number > line
            && code.len() - code.trim_start().len() == indentation
            && matches!(code.trim(), "}" | "},")
        {
            end = end.min(number.saturating_add(trailing));
        }
    }
    excerpt.join("\n")
}

fn rejected_cli_declaration(diagnostic: &str) -> Option<String> {
    assertion::rejected_cli_argument(diagnostic)?;
    let (_, usage) = diagnostic.split_once("Usage: ")?;
    let command = usage.split_ascii_whitespace().nth(1)?;
    if command.is_empty() || command.len() > 48 || !command.bytes().all(|b| b.is_ascii_lowercase())
    {
        return None;
    }
    let (first, tail) = command.split_at(1);
    Some(format!("{}{tail} {{", first.to_ascii_uppercase()))
}

fn named_cli_directory(task: &Task) -> Option<&str> {
    let paths: BTreeSet<_> = task
        .inline_references()
        .filter_map(|p| p.rsplit_once('/').map(|(directory, _)| directory))
        .filter(|directory| {
            let path = Path::new(directory);
            path.components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
                && task.names_path(&path.join("main.rs"))
        })
        .collect();
    (paths.len() == 1).then(|| paths.first().copied()).flatten()
}

struct SearchObservation<'a> {
    query: &'a str,
    scope: Option<&'a str>,
    locations: Vec<SourceLocation<'a>>,
}

struct SourceLocation<'a> {
    path: &'a str,
    line: usize,
    source: &'a str,
}

impl SourceLocation<'_> {
    fn appears_in(&self, entry: &ToolExchange) -> bool {
        entry
            .file_version()
            .is_some_and(|(path, _)| path == self.path)
            && entry
                .result
                .output
                .lines()
                .filter_map(assertion::numbered_row)
                .any(|(line, code)| line == self.line && code.trim() == self.source.trim())
    }
}

impl SearchObservation<'_> {
    fn focused_read(&self) -> Option<ToolCall> {
        let [target] = self.locations.as_slice() else {
            return None;
        };
        let (before, after) = if self.query.starts_with("fn ") {
            (4, 72)
        } else {
            (28, 48)
        };
        Some(ToolCall::ReadFile {
            path: target.path.to_owned(),
            start_line: Some(target.line.saturating_sub(before).max(1)),
            end_line: Some(target.line.saturating_add(after)),
        })
    }

    fn declaration_read(&self, history: &[ToolExchange]) -> Option<ToolCall> {
        self.read_cli_location(history, |source| source == self.query)
    }

    fn dispatch_read(&self, history: &[ToolExchange]) -> Option<ToolCall> {
        self.read_cli_location(history, |source| dispatch_variant(source, self.query))
    }

    fn dispatch_callee_read(&self, history: &[ToolExchange], task: &Task) -> Option<ToolCall> {
        let ToolCall::ReadFile { path, .. } = self.dispatch_read(&[])? else {
            return None;
        };
        let dispatch = self
            .locations
            .iter()
            .find(|hit| hit.path == path && dispatch_variant(hit.source.trim(), self.query))?;
        let (_, observed) = current_path_reads(history, dispatch.path).find(|(_, entry)| {
            entry
                .result
                .output
                .lines()
                .filter_map(assertion::numbered_row)
                .any(|(line, _)| line == dispatch.line)
        })?;
        let directory = Path::new(dispatch.path).parent()?;
        let source = observed
            .result
            .output
            .lines()
            .filter_map(assertion::numbered_row);
        let mut names = BTreeSet::new();
        for (_, code) in source
            .skip_while(|(line, _)| *line <= dispatch.line)
            .take(20)
        {
            let code = code.trim();
            if code == "}" || code == "}," {
                break;
            }
            let Some((module, _)) = dispatch_call(code) else {
                continue;
            };
            let candidate = directory.join(format!("{module}.rs"));
            if task.names_path(&candidate) {
                names.insert(candidate);
            }
        }
        if names.len() != 1 {
            return None;
        }
        let path = names.first()?.to_str()?;
        let call = ToolCall::ReadFile {
            path: path.into(),
            start_line: Some(1),
            end_line: Some(48),
        };
        (!history[path_history_start(history, Path::new(path))..]
            .iter()
            .any(|entry| entry.intent.call == call)
            && current_path_reads(history, path).next().is_none())
        .then_some(call)
    }

    fn unique_location(&self, matches: impl Fn(&str) -> bool) -> Option<&SourceLocation<'_>> {
        let mut candidates = self
            .locations
            .iter()
            .filter(|hit| matches(hit.source.trim()));
        let target = candidates.next()?;
        candidates.next().is_none().then_some(target)
    }

    fn read_cli_location(
        &self,
        history: &[ToolExchange],
        matches: impl Fn(&str) -> bool,
    ) -> Option<ToolCall> {
        let target = self.unique_location(matches)?;
        let observation = ToolCall::ReadFile {
            path: target.path.to_owned(),
            start_line: Some(target.line.saturating_sub(18).max(1)),
            end_line: Some(target.line.saturating_add(52)),
        };
        let covered = history[path_history_start(history, Path::new(target.path))..]
            .iter()
            .any(|entry| entry.intent.call == observation && entry.file_version().is_none())
            || current_path_reads(history, target.path).any(|(_, entry)| {
                entry.intent.call == observation || covers_cli_site(&entry.result.output, target)
            });
        (!covered).then_some(observation)
    }

    fn definition_probe(&self) -> Option<ToolCall> {
        let path = self.scope?;
        if !path.ends_with(".rs")
            || self.locations.len() < 2
            || !self.locations.iter().all(|hit| hit.path == path)
            || !is_rust_identifier(self.query)
        {
            return None;
        }
        Some(ToolCall::Search {
            query: format!("fn {}", self.query.to_ascii_lowercase()),
            path: Some(path.to_owned()),
        })
    }
}

fn covers_cli_site(source: &str, target: &SourceLocation<'_>) -> bool {
    let mut rows = source.lines().filter_map(assertion::numbered_row);
    if !rows.any(|(line, code)| line == target.line && code == target.source) {
        return false;
    }
    let indentation = target.source.len() - target.source.trim_start().len();
    rows.any(|(line, code)| {
        line >= target.line.saturating_add(20)
            || (matches!(code.trim(), "}" | "},")
                && code.len() - code.trim_start().len() == indentation)
    })
}

fn dispatch_variant(source: &str, query: &str) -> bool {
    source
        .rsplit_once("::")
        .is_some_and(|(prefix, suffix)| is_rust_identifier(prefix) && suffix == query)
}

fn source_search<'a>(entry: &'a ToolExchange, task: &Task) -> Option<SearchObservation<'a>> {
    let ToolCall::Search { query, path } = &entry.intent.call else {
        return None;
    };
    if entry.result.status != ToolStatus::Ok || entry.intent.effect != Effect::ReadOnly {
        return None;
    }
    let scope = path.as_deref();
    let locations = source_search_locations(&entry.result.output, query, scope, task)?;
    Some(SearchObservation {
        query,
        scope,
        locations,
    })
}

fn source_search_locations<'a>(
    output: &'a str,
    query: &str,
    scope: Option<&str>,
    task: &Task,
) -> Option<Vec<SourceLocation<'a>>> {
    let mut rows = output.lines();
    let heading = rows.next()?;
    let (count, _) = heading.strip_prefix("Matches: ")?.split_once('.')?;
    if !heading.ends_with(" Limited: false.")
        || rows.clone().count() != count.parse::<usize>().ok()?
    {
        return None;
    }
    let mut locations = Vec::new();
    for row in rows {
        let (path, location) = row.split_once(':')?;
        let (line, source) = location.split_once(':')?;
        let line = line.parse::<usize>().ok()?;
        let path_in_scope = scope.is_none_or(|scope| Path::new(path).starts_with(scope));
        if path_in_scope && task.names_path(Path::new(path)) && is_source_hit(source, query, line) {
            locations.push(SourceLocation { path, line, source });
        }
    }
    Some(locations)
}

fn is_source_hit(source: &str, query: &str, line: usize) -> bool {
    let source = source.trim_start();
    line > 0
        && !query.is_empty()
        && source.contains(query)
        && !["//", "(\"", "\""]
            .iter()
            .any(|prefix| source.starts_with(prefix))
}

fn is_rust_identifier(query: &str) -> bool {
    let mut bytes = query.bytes();
    query.len() <= 64
        && bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn refine_source_search(
    history: &[ToolExchange],
    observations: &[SearchObservation<'_>],
    delivery: &DeliveryBudget<'_>,
) -> Option<ToolCall> {
    if !delivery.can_use_discovery_slots_before_edit(2)
        || history.iter().any(|entry| {
            matches!(&entry.intent.call, ToolCall::Search { query, .. } if query.starts_with("fn "))
        })
    {
        return None;
    }
    observations
        .iter()
        .find_map(SearchObservation::definition_probe)
}

pub(super) fn near_delivery_budget(run: &Run, remaining_tokens: u64) -> bool {
    let output = run.budget.output_tokens;
    matches!(
        run.profile,
        ProfileId::OpenAiResponsesV3
            | ProfileId::OpenAiResponsesV4
            | ProfileId::OpenAiResponsesV5
            | ProfileId::OpenAiResponsesV6
            | ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
            | ProfileId::OpenAiResponsesV9
    ) && remaining_tokens <= output.saturating_mul(2).saturating_add(output / 2)
}

pub(super) fn delivery_recheck(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if workspace == &run.baseline
        || ledger.recovery_start.is_some()
        || missing.len() != ledger.task.acceptance_criteria.len()
        || !delivery.is_some_and(DeliveryBudget::can_recheck_before_write)
    {
        return None;
    }
    let history = ledger.run_history();
    let mut checks = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.after_write.is_none() && can_recheck(check, history, run));
    let single = checks.next()?;
    checks.next().is_none().then(|| ToolCall::Verify {
        criterion_id: single.id.clone(),
    })
}

fn can_recheck(check: &AcceptanceCriterion, history: &[ToolExchange], run: &Run) -> bool {
    let Some((index, entry)) = history.iter().enumerate().rfind(|(_, entry)| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
    }) else {
        return false;
    };
    let Some(proof) = entry.failed_verification(check, run.task_revision) else {
        return false;
    };
    proof.before == run.baseline
        && history[index + 1..]
            .iter()
            .flat_map(ToolExchange::confirmed_file_edits)
            .any(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
}

pub(super) fn next_check(
    ledger: &Ledger,
    tool_limit: u64,
    allows: impl Fn(&str) -> bool,
) -> Option<ToolCall> {
    // Leave a slot for the model to act on the diagnostic.
    if tool_limit.saturating_sub(ledger.run_tools) <= 1 {
        return None;
    }
    let history = ledger.revision_history();
    ledger.task.acceptance_criteria.iter().find_map(|check| {
        let path = Path::new(check.after_write.as_deref()?);
        (wrote_path(history, path)
            && !history.iter().any(|entry| {
                entry.result.status != ToolStatus::Skipped
                    && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
            }) && allows(&check.id))
        .then(|| ToolCall::Verify {
            criterion_id: check.id.clone(),
        })
    })
}

/// Inspect a settled ordinary edit batch using the narrowest existing check.
pub(super) fn next_after_adaptive_edit(ledger: &Ledger, run: &Run) -> Option<ToolCall> {
    let remaining = run.budget.tools.saturating_sub(ledger.run_tools);
    if super::solution::requires_solution_workflow(ledger) || remaining == 0 {
        return None;
    }
    let history = ledger.revision_history();
    let last_edit = super::change_plan::last_edit(history)?;
    let eligible = |check: &&AcceptanceCriterion| {
        check
            .after_write
            .as_deref()
            .is_none_or(|path| wrote_path(history, Path::new(path)))
    };
    let mut checks = ledger.task.acceptance_criteria.iter().filter(eligible);
    let behavior = checks
        .clone()
        .find(|check| check.id == "behavior" || check.is_behavior());
    let fallback = || {
        ledger.task.compile_check().filter(eligible).or_else(|| {
            let only = checks.next()?;
            checks.next().is_none().then_some(only)
        })
    };
    let settled = &history[last_edit + 1..];
    if behavior.is_none()
        && remaining > 1
        && let Some(call) = authorized_behavior(&ledger.task, &run.granted_commands, settled)
    {
        return Some(call);
    }
    let criterion = behavior.or_else(fallback)?;
    let call = ToolCall::Verify {
        criterion_id: criterion.id.clone(),
    };
    (!attempted(settled, &call)).then_some(call)
}

fn attempted(history: &[ToolExchange], call: &ToolCall) -> bool {
    history
        .iter()
        .any(|entry| entry.result.status != ToolStatus::Skipped && entry.intent.call == *call)
}

fn authorized_behavior(
    task: &Task,
    grants: &[Vec<String>],
    settled: &[ToolExchange],
) -> Option<ToolCall> {
    // Choose only an unambiguous existing Cargo test grant. Never construct a
    // new argv or guess which of several authorized suites is relevant.
    let suites: BTreeSet<_> = task
        .allowed_commands
        .iter()
        .chain(grants)
        .filter(|argv| {
            is_running_cargo_test(argv)
                && !task
                    .acceptance_criteria
                    .iter()
                    .any(|check| &check.argv == *argv)
        })
        .collect();
    let argv = suites.first().filter(|_| suites.len() == 1)?;
    let observed = ToolCall::RunCommand {
        argv: (*argv).to_vec(),
    };
    let call = ToolCall::VerifyCommand {
        argv: (*argv).to_vec(),
    };
    (!attempted(settled, &call) && !attempted(settled, &observed)).then_some(call)
}

fn is_running_cargo_test(argv: &[String]) -> bool {
    let [command, args @ ..] = argv else {
        return false;
    };
    let args = match args {
        [selector, rest @ ..] if selector.starts_with('+') => rest,
        _ => args,
    };
    Path::new(command)
        .file_name()
        .is_some_and(|file| file == "cargo" || file == "cargo.exe")
        && args.first().is_some_and(|arg| arg == "test")
        && !args.iter().any(|arg| arg == "--no-run" || arg == "--list")
}

#[cfg(test)]
#[test]
fn automatic_behavior_uses_only_one_exact_grant_that_runs_tests() {
    let task = Task {
        id: "task".into(),
        revision: 1,
        goal: "Run focused behavior checks".into(),
        constraints: vec![],
        acceptance_criteria: vec![],
        allowed_commands: vec![],
    };
    let args = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).into())
            .collect::<Vec<String>>()
    };
    let suite = args(&["cargo", "test", "--workspace", "--locked", "--offline"]);
    assert_eq!(
        authorized_behavior(&task, std::slice::from_ref(&suite), &[]),
        Some(ToolCall::VerifyCommand {
            argv: suite.clone()
        })
    );
    assert!(
        authorized_behavior(&task, &[suite, args(&["cargo", "test", "-p", "core"])], &[]).is_none()
    );
    assert!(authorized_behavior(&task, &[args(&["cargo", "test", "--no-run"])], &[]).is_none());
    assert!(authorized_behavior(&task, &[args(&["cargo", "test", "--", "--list"])], &[]).is_none());
}

pub(super) fn after_first_source_edit(ledger: &Ledger, run: &Run) -> Option<ToolCall> {
    if !matches!(
        run.profile,
        ProfileId::DeepSeekFlashMessagesV18 | ProfileId::DeepSeekFlashMessagesV19
    ) || ledger.recovery_start.is_some()
        || run.budget.tools.saturating_sub(ledger.run_tools)
            <= ledger.task.acceptance_criteria.len() as u64 + 1
    {
        return None;
    }
    let compile = ledger
        .task
        .compile_check()
        .filter(|check| check.after_write.is_none())?;
    let history = ledger.revision_history();
    let first_edit = history.iter().position(|entry| {
        entry.confirmed_file_edits().iter().any(|change| {
            change.path.ends_with(".rs")
                && change.before.as_deref() != Some(change.after.as_str())
                && !ledger
                    .task
                    .acceptance_criteria
                    .iter()
                    .any(|check| check.after_write.as_deref() == Some(change.path.as_str()))
        })
    })?;
    let checked = history[first_edit + 1..].iter().any(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
    });
    (!checked).then(|| ToolCall::Verify {
        criterion_id: compile.id.clone(),
    })
}

pub(super) fn behavior_after_preflight(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    let preflight = match run.profile {
        ProfileId::DeepSeekFlashMessagesV19 => ledger.task.compile_check(),
        ProfileId::OpenAiResponsesV9 => ledger.task.criterion("quality"),
        _ => None,
    }?;
    if ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "behavior")
        || missing.iter().any(|id| id == &preflight.id)
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64
    {
        return None;
    }
    let behavior = ledger.task.criterion("behavior")?;
    if behavior.after_write.is_some() {
        return None;
    }
    let history = ledger.revision_history();
    let last_edit = history
        .iter()
        .rposition(|entry| entry.confirmed_single_file_edit().is_some())?;
    let checked = history[last_edit + 1..].iter().any(|entry| {
        entry
            .result
            .verification_evidence
            .as_deref()
            .is_some_and(|proof| {
                proof.criterion_id == behavior.id
                    && proof.task_revision == run.task_revision
                    && proof.before == *workspace
                    && proof.after.as_ref() == Some(workspace)
            })
    });
    (!checked).then(|| ToolCall::Verify {
        criterion_id: behavior.id.clone(),
    })
}

pub(super) fn compile_after_failed_behavior(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    let compile = ledger
        .task
        .compile_check()
        .filter(|check| check.after_write.is_none())?;
    if !run.profile.stages_cli_dependency()
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == &compile.id)
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64
    {
        return None;
    }
    let (index, failure) = current_failure(ledger, run, workspace, "behavior")?;
    if run.profile == ProfileId::BaselineV1 {
        cli_contract_search(&ledger.task, &failure.result.output)?;
    }
    let history = ledger.history.get(..index)?;
    let last_effect = history
        .iter()
        .rposition(ToolExchange::may_change_workspace)?;
    let change = history[last_effect].confirmed_single_file_edit()?;
    if !ledger.task.names_path(Path::new(&change.path)) {
        return None;
    }
    let attempted = ledger.history[last_effect + 1..].iter().any(|entry| {
        matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
            && entry.result.status != ToolStatus::Skipped
    });
    (!attempted).then(|| ToolCall::Verify {
        criterion_id: compile.id.clone(),
    })
}

pub(super) fn quality_after_test_failure(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "quality")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64 + 2
    {
        return None;
    }
    let quality = ledger
        .task
        .criterion("quality")
        .filter(|check| check.after_write.is_none())?;
    let has_executed_failure = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.after_write.is_some())
        .filter_map(|check| current_failure(ledger, run, workspace, &check.id))
        .any(|(_, entry)| {
            let log = &entry.result.output;
            log.contains("test result: FAILED.") && !assertion::nested_fixture_failure(log)
        });
    if !has_executed_failure {
        return None;
    }
    let already_checked = ledger.revision_history().iter().rev()
        .take_while(|entry| !entry.may_change_workspace())
        .any(|entry| {
            matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == quality.id)
                && entry.result.status != ToolStatus::Skipped
        });
    (!already_checked).then(|| ToolCall::Verify {
        criterion_id: quality.id.clone(),
    })
}

pub(super) fn quality_after_verified_behavior(
    ledger: &Ledger,
    run: &Run,
    missing: &[String],
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    let staged_cli = run.profile.stages_cli_dependency();
    if (!staged_cli && run.profile != ProfileId::OpenAiResponsesV9)
        || ledger.recovery_start.is_some()
        || missing.iter().any(|id| id == "behavior")
        || !missing.iter().any(|id| id == "quality")
        || !delivery.is_some_and(|plan| plan.has_pending_write() && plan.can_inspect_before_edit())
    {
        return None;
    }
    ledger.task.criterion("behavior")?;
    let quality = ledger
        .task
        .criterion("quality")
        .filter(|check| check.after_write.is_none())?;
    let history = ledger.revision_history();
    let last_edit = history
        .iter()
        .rposition(|entry| !entry.confirmed_file_edits().is_empty())?;
    if run.profile == ProfileId::BaselineV1 {
        let behavior = ledger.task.criterion("behavior")?;
        history[..last_edit].iter().rev().find(|entry| {
            entry
                .failed_verification(behavior, run.task_revision)
                .is_some()
                && cli_contract_search(&ledger.task, &entry.result.output).is_some()
        })?;
    }
    let since = if staged_cli { last_edit + 1 } else { 0 };
    let attempted = history[since..].iter().any(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == quality.id)
    });
    (!attempted).then(|| ToolCall::Verify {
        criterion_id: quality.id.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_method_signature_must_be_contiguous_in_the_current_read() {
        let declaration = "pub fn page(";
        let source = "17 |     pub fn page(\n18 |         &self,\n19 |         after: u64,\n20 |     ) -> Vec<Event> {\n21 |         Vec::new()";
        let signature = observed_public_signature(source, declaration).unwrap();
        assert!(signature.contains("after: u64") && signature.ends_with('{'));
        assert!(!signature.contains("Vec::new()"));
        assert!(observed_public_signature(&source.replace("19 |", "21 |"), declaration).is_none());
        assert!(observed_public_signature(source, "pub fn obsolete(").is_none());
    }
    use crate::{
        event::{Envelope, Event},
        model::ModelBinding,
        ports::{
            FileChange, FileReadDigest, TextReplacement, ToolIntent, ToolResult,
            VerificationEvidence,
        },
    };

    const HEADER: &str =
        "Matches: 1. Unreadable, non-text or oversized files skipped: 0. Limited: false.\n";

    #[test]
    fn baseline_preflight_requires_one_explicit_registered_check() {
        let check = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Exercise the current behavior.".into(),
            argv: vec!["fixture".into()],
            kind: None,
            after_write: None,
        };
        let mut task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Retain the existing interface. Reproduce with the\nregistered behavior check before editing, then repair.".into(),
            constraints: vec![],
            acceptance_criteria: vec![check.clone()],
            allowed_commands: vec![],
        };
        assert_eq!(requested_baseline_criterion(&task), Some(&check));
        task.goal = "Run the registered `behavior` check before editing.".into();
        assert_eq!(requested_baseline_criterion(&task), Some(&check));
        for ignored in [
            "Do not run the registered behavior check before editing.",
            "Run the behavior check before editing.",
            "Run the registered missing check before editing.",
            "Run the registered behavior check before editing if available.",
            "Run the registered behavior check before editing. Reproduce with the registered behavior check before editing.",
        ] {
            task.goal = ignored.into();
            assert_eq!(requested_baseline_criterion(&task), None, "{ignored}");
        }
        task.goal = "Run the registered behavior check before editing.".into();
        task.acceptance_criteria[0].after_write = Some("tests/behavior.rs".into());
        assert_eq!(requested_baseline_criterion(&task), None);
    }

    #[test]
    fn diagnostic_selects_only_one_bare_callee_from_observed_code() {
        let source = "1 | fn decode(data: &[u8]) {\n2 |     let output = unpack(data);\n3 |     cache.store(output);\n4 |     // transform(data);\n5 |     report(output);\n6 | }\n";
        assert_eq!(
            unique_callee(source, "decode output changed after unpack and store"),
            Some("unpack")
        );
        assert_eq!(unique_callee(source, "unpack and report changed"), None);
        assert_eq!(unique_callee(source, "transform or decode changed"), None);
    }

    #[test]
    fn cli_edit_focus_requires_the_observed_callee_and_declaration() {
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Wire `src/{main,commands,inspection}.rs`".into(),
            constraints: Vec::new(),
            acceptance_criteria: Vec::new(),
            allowed_commands: Vec::new(),
        };
        let observed = [
            serde_json::json!({"path":"src/main.rs","untrusted_source":"10 |     Status {\n"}),
            serde_json::json!({"path":"src/commands.rs","untrusted_source":concat!(
                "40 |         Action::Status {\n41 |             task,\n42 |         } => {\n",
                "43 |             inspection::status(task);\n44 |         }\n"
            )}),
            serde_json::json!({"path":"src/inspection.rs","untrusted_source":"1 | pub(crate) fn status(task: String) {\n"}),
        ];
        let dispatch = Path::new("src/commands.rs");
        assert!(cli_callee_source(&task, &observed[..2], dispatch, "Status {").is_none());
        assert!(cli_callee_source(&task, &observed[1..], dispatch, "Status {").is_none());
        assert!(cli_callee_source(&task, &observed, dispatch, "Status {").is_some());
    }

    #[test]
    fn a_truncated_cli_arm_requires_a_focused_read() {
        let site = SourceLocation {
            path: "src/commands.rs",
            line: 200,
            source: "        Action::Status {",
        };
        let prefix = "199 |         }\n200 |         Action::Status {\n";
        let arm = concat!(
            "201 |             task,\n",
            "202 |         } => {\n",
            "203 |             inspection::status(task);\n",
            "204 |         }\n",
        );
        assert!(!covers_cli_site(prefix, &site));
        assert!(covers_cli_site(&format!("{prefix}{arm}"), &site));
    }

    #[test]
    fn cli_detail_adds_requested_lines_without_replaying_a_visible_range() {
        let path = "src/commands.rs";
        let text = "8 | fn inspect() {\n9 |     browse();\n10 | }\n";
        let mut shown = SourceCoverage::default();
        shown.record(path, "8 | fn inspect() {\n9 |     browse();\n");
        assert_eq!(new_cli_source(path, text, &shown), Some(text));
        shown.record(path, "10 | }\n");
        assert_eq!(new_cli_source(path, text, &shown), None);
    }

    #[test]
    fn dependency_excerpt_can_keep_the_boundary_after_the_method() {
        let source = "8 |     fn read() {\n9 |         open();\n10 |     }\n11 | }\n12 | \n13 | fn next() {\n14 | }";
        let declaration = "    fn read() {";
        let entry = cli_source_excerpt(source, 8, declaration, 0);
        assert!(entry.ends_with("10 |     }"));
        let dependency = cli_source_excerpt(source, 8, declaration, 3);
        assert!(dependency.ends_with("13 | fn next() {"));
    }

    #[test]
    fn cli_contract_observations_require_a_named_unambiguous_entry_point() {
        let usage = "error: unexpected argument '--window' found\nUsage: cli inspect --json";
        assert_eq!(
            rejected_cli_declaration(usage).as_deref(),
            Some("Inspect {")
        );
        assert!(rejected_cli_declaration("Usage: cli inspect --json").is_none());
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Extend `crates/cli/src/{main,commands}.rs`".into(),
            constraints: Vec::new(),
            acceptance_criteria: Vec::new(),
            allowed_commands: Vec::new(),
        };
        let directory = named_cli_directory(&task);
        assert_eq!(directory, Some("crates/cli/src"));
        let references = format!("{HEADER}crates/cli/src/main.rs:74:    Inspect {{\n");
        let observation = SearchObservation {
            query: "Inspect {",
            scope: directory,
            locations: source_search_locations(&references, "Inspect {", directory, &task).unwrap(),
        };
        assert_eq!(
            observation.declaration_read(&[]),
            Some(ToolCall::ReadFile {
                path: "crates/cli/src/main.rs".into(),
                start_line: Some(56),
                end_line: Some(126),
            })
        );
        assert!(observation.dispatch_read(&[]).is_none());
    }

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
    fn cli_receipts_survive_edits_outside_their_scope() {
        let caller = "src/cli/command.rs";
        let search = ToolCall::Search {
            query: "Status {".into(),
            path: Some("src/cli".into()),
        };
        let changed = |path: &str| {
            exchange(
                ToolCall::EditFile {
                    path: path.into(),
                    version_id: 1,
                    edits: vec![],
                },
                Effect::Files(vec![FileChange {
                    path: path.into(),
                    before: Some("old".into()),
                    after: "new".into(),
                    preserve_displaced: true,
                }]),
                ToolResult::new(ToolStatus::Ok, ""),
            )
        };
        let read = |version: &str| {
            let mut result = ToolResult::new(ToolStatus::Ok, "src/cli/command.rs\n7 | Status {");
            result.file_read_sha256 = Some(Box::new(FileReadDigest(version.into())));
            exchange(
                ToolCall::ReadFile {
                    path: caller.into(),
                    start_line: Some(7),
                    end_line: Some(7),
                },
                Effect::ReadOnly,
                result,
            )
        };
        let mut history = vec![
            exchange(
                search.clone(),
                Effect::ReadOnly,
                ToolResult::new(ToolStatus::Ok, ""),
            ),
            read("old"),
            changed("src/storage/events.rs"),
        ];
        assert_eq!(cli_search_receipt(&history, &search).unwrap().0, 0);
        assert_eq!(current_path_reads(&history, caller).next().unwrap().0, 1);
        history.push(changed("src/cli/other.rs"));
        assert!(cli_search_receipt(&history, &search).is_none());
        assert_eq!(current_path_reads(&history, caller).next().unwrap().0, 1);
        history.push(changed(caller));
        assert!(current_path_reads(&history, caller).next().is_none());
        history.extend([read("new"), read("later")]);
        assert_eq!(
            current_path_reads(&history, caller)
                .map(|(index, _)| index)
                .collect::<Vec<_>>(),
            vec![6],
        );
        history.push(exchange(
            ToolCall::Verify {
                criterion_id: "unknown_effect".into(),
            },
            Effect::Command,
            ToolResult::new(ToolStatus::Error, ""),
        ));
        assert!(current_path_reads(&history, caller).next().is_none());
    }

    #[test]
    fn added_dependency_survives_caller_edits_but_requires_current_source() {
        let storage = "src/storage.rs";
        let caller = "src/caller.rs";
        let signature = "pub fn page(&self) -> Vec<Event> {";
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Implement pagination in `src/storage.rs` and `src/caller.rs`.".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let write = |path: &str, before: &str, after: &str, new: &str| {
            exchange(
                ToolCall::EditFile {
                    path: path.into(),
                    version_id: 1,
                    edits: vec![TextReplacement {
                        old: "anchor".into(),
                        new: new.into(),
                    }],
                },
                Effect::Files(vec![FileChange {
                    path: path.into(),
                    before: Some(before.into()),
                    after: after.into(),
                    preserve_displaced: true,
                }]),
                ToolResult::new(ToolStatus::Ok, ""),
            )
        };
        let read = |digest: &str| {
            let mut result =
                ToolResult::new(ToolStatus::Ok, format!("{storage}\n7 | {signature}\n"));
            result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
            exchange(
                ToolCall::ReadFile {
                    path: storage.into(),
                    start_line: Some(7),
                    end_line: Some(10),
                },
                Effect::ReadOnly,
                result,
            )
        };
        let dependency = write(storage, "old", "new", signature);
        let caller_edit = write(caller, "v1", "v2", "some call");
        assert_eq!(
            added_public_dependency(
                &task,
                &[dependency.clone(), read("new"), caller_edit.clone()],
                caller
            ),
            Some(serde_json::json!({"path": storage, "signature": signature})),
        );
        assert!(
            added_public_dependency(
                &task,
                &[dependency.clone(), caller_edit, read("old")],
                caller
            )
            .is_none()
        );
        assert!(
            added_public_dependency(
                &task,
                &[dependency.clone(), read("new"), read("changed-externally")],
                caller
            )
            .is_none()
        );
        let updated = write(storage, "new", "other", "replacement");
        assert!(
            added_public_dependency(&task, &[dependency.clone(), read("new"), updated], caller)
                .is_none()
        );
        let command = exchange(
            ToolCall::Verify {
                criterion_id: "unconfirmed".into(),
            },
            Effect::Command,
            ToolResult::new(ToolStatus::Error, ""),
        );
        assert!(
            added_public_dependency(&task, &[dependency, read("new"), command], caller).is_none()
        );
    }

    #[test]
    fn scoped_cli_search_reads_only_a_unique_named_definition() {
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Wire the CLI into `src/storage.rs`.".into(),
            constraints: Vec::new(),
            acceptance_criteria: Vec::new(),
            allowed_commands: Vec::new(),
        };
        let search = |path: &str, query: &str| ToolCall::Search {
            path: Some(path.into()),
            query: query.into(),
        };
        let named = search("src/storage.rs", "fn read(");
        assert!(named_definition_search(&task, &named));
        assert!(!named_definition_search(
            &task,
            &search("src/foreign.rs", "fn read(")
        ));
        assert!(!named_definition_search(
            &task,
            &search("src/storage.rs", "read")
        ));
        let mut result = exchange(
            named,
            Effect::ReadOnly,
            ToolResult::new(
                ToolStatus::Ok,
                format!("{HEADER}src/storage.rs:134:    fn read(&self) {{\n"),
            ),
        );
        assert_eq!(
            cli_definition_read(&task, std::slice::from_ref(&result)),
            Some(ToolCall::ReadFile {
                path: "src/storage.rs".into(),
                start_line: Some(131),
                end_line: Some(174)
            })
        );
        let no_match = exchange(
            search("src/storage.rs", "fn events("),
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Ok, HEADER.replace("Matches: 1", "Matches: 0")),
        );
        assert_eq!(
            cli_definition(&task, &[result.clone(), no_match])
                .unwrap()
                .line,
            134
        );
        result.result.output = format!(
            "{}src/storage.rs:198:    fn read(&self) {{\n",
            result.result.output.replacen("Matches: 1", "Matches: 2", 1)
        );
        assert!(cli_definition_read(&task, &[result]).is_none());
    }

    #[test]
    fn search_locations_require_complete_results_and_named_source() {
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Change `src/search.rs`".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let parse = |output| {
            source_search_locations(output, "fn search", None, &task).map(|locations| {
                locations
                    .iter()
                    .map(|location| location.line)
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            parse(
                "Matches: 2. Limited: false.\nsrc/search.rs:399:    fn search(\ndocs/old.diff:420:+ fn search("
            ),
            Some(vec![399])
        );
        assert_eq!(
            parse("Matches: 1. Limited: false.\nsrc/search.rs:0:fn search("),
            Some(vec![])
        );
        assert_eq!(
            parse(
                "Matches: 1. Limited: false.\nsrc/search.rs:399:    (\"fn search\", \"description\"),"
            ),
            Some(vec![])
        );
        assert_eq!(
            parse("Matches: 1. Limited: false.\nsrc/other.rs:399:fn search("),
            Some(vec![])
        );
        assert_eq!(
            parse("Matches: 2. Limited: false.\nsrc/search.rs:399:fn search("),
            None
        );
        assert_eq!(
            parse("Matches: 1. Limited: true.\nsrc/search.rs:399:fn search("),
            None
        );
    }

    #[test]
    fn opens_a_bounded_named_source_read_once_after_confirmed_baseline_failure() {
        let behavior = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Fail on the original source".into(),
            argv: vec!["fixture".into()],
            kind: None,
            after_write: None,
        };
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Correct `src/{search,read}.rs` and add regression coverage".into(),
            constraints: vec![],
            acceptance_criteria: vec![
                behavior.clone(),
                AcceptanceCriterion {
                    id: "regression".into(),
                    kind: None,
                    after_write: Some("tests/regression.rs".into()),
                    ..behavior.clone()
                },
            ],
            allowed_commands: vec![],
        };
        let mut ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            seq: 1,
            at_ms: 0,
            task_id: task.id.clone(),
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
                documents: vec![],
            },
        }])
        .unwrap();
        let baseline = Snapshot {
            fingerprint: "baseline".into(),
            head: None,
        };
        let mut run = Run {
            id: "run".into(),
            resumed_from: None,
            task_revision: 1,
            baseline: baseline.clone(),
            baseline_diff: None,
            model: ModelBinding::Fake {
                script: "fixture".into(),
            },
            profile: ProfileId::DeepSeekFlashMessagesV19,
            client: None,
            budget: Default::default(),
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            repair_regression: None,
            acknowledge_uncertain: false,
        };
        let mut failure = ToolResult::new(ToolStatus::Error, "recorded failure");
        failure.verification_evidence = Some(Box::new(VerificationEvidence {
            task_revision: 1,
            criterion_id: behavior.id.clone(),
            argv: behavior.argv,
            exit_code: Some(1),
            before: baseline.clone(),
            after: Some(baseline.clone()),
            no_tests_executed: false,
            cargo_test: None,
            isolated_input: None,
            legacy: false,
        }));
        ledger.history = vec![exchange(
            ToolCall::Verify {
                criterion_id: behavior.id,
            },
            Effect::Command,
            failure,
        )];
        let search = |path: &str| {
            exchange(
                ToolCall::Search {
                    query: "fn search".into(),
                    path: Some(path.to_owned()),
                },
                Effect::ReadOnly,
                ToolResult::new(ToolStatus::Ok, format!("{HEADER}{path}:399:    fn search(")),
            )
        };
        ledger.history.push(search("src/unrelated.rs"));
        let missing = ["behavior".into(), "regression".into()];
        let planned_read = |ledger: &Ledger, run: &Run, snapshot: &Snapshot, slots| {
            let budget = DeliveryBudget::plan(ledger, &missing, slots);
            prewrite_search_action(ledger, run, snapshot, budget.as_ref())
        };
        assert_eq!(planned_read(&ledger, &run, &baseline, 12), None);
        ledger.history.pop();
        ledger.history.push(exchange(
            ToolCall::Search { query: "Search".into(), path: Some("src/search.rs".into()) },
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Ok, "Matches: 2. Limited: false.\nsrc/search.rs:295:ToolCall::Search { .. } => {\nsrc/search.rs:406:return Err(error(\"Search failed\"));"),
        ));
        ledger.history.push(exchange(
            ToolCall::Search {
                query: "search".into(),
                path: Some("src/read.rs".into()),
            },
            Effect::ReadOnly,
            ToolResult::new(
                ToolStatus::Ok,
                format!("{HEADER}src/read.rs:26:    (\"search\", \"description\"),"),
            ),
        ));
        let refine = ToolCall::Search {
            query: "fn search".into(),
            path: Some("src/search.rs".into()),
        };
        assert_eq!(
            planned_read(&ledger, &run, &baseline, 12),
            Some(refine.clone())
        );
        assert_eq!(planned_read(&ledger, &run, &baseline, 5), None);
        ledger.history.push(exchange(
            refine,
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Ok, "Matches: 0. Limited: false.\n"),
        ));
        assert_eq!(planned_read(&ledger, &run, &baseline, 12), None);
        ledger.history.pop();
        ledger.history.push(search("src/search.rs"));
        let expected = ToolCall::ReadFile {
            path: "src/search.rs".into(),
            start_line: Some(395),
            end_line: Some(471),
        };
        for profile in [
            ProfileId::DeepSeekFlashMessagesV19,
            ProfileId::OpenAiResponsesV9,
            ProfileId::BaselineV1,
        ] {
            run.profile = profile;
            assert_eq!(
                planned_read(&ledger, &run, &baseline, 12),
                Some(expected.clone())
            );
        }
        assert_eq!(planned_read(&ledger, &run, &baseline, 3), None);
        let changed = Snapshot {
            fingerprint: "changed".into(),
            head: None,
        };
        assert_eq!(planned_read(&ledger, &run, &changed, 12), None);
        ledger.history.push(exchange(
            expected.clone(),
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Error, "read failed"),
        ));
        assert_eq!(planned_read(&ledger, &run, &baseline, 12), None);
        ledger.history[0].result.output = "AssertionError: preview omitted the match".into();
        let mut caller = ToolResult::new(
            ToolStatus::Ok,
            "src/search.rs sha256=current\n440 |     preview(line, 512)\n",
        );
        caller.file_read_sha256 = Some(Box::new(crate::ports::FileReadDigest("current".into())));
        *ledger.history.last_mut().unwrap() = exchange(expected, Effect::ReadOnly, caller);
        assert_eq!(
            planned_read(&ledger, &run, &baseline, 12),
            Some(ToolCall::Search {
                query: "fn preview(".into(),
                path: Some("src/search.rs".into()),
            }),
        );

        ledger.task.goal = concat!(
            "Update the resolve tool description.\n",
            "Only change `src/{dispatch,handlers}.rs` and `tests/regression.rs`."
        )
        .into();
        ledger.history.truncate(1);
        assert_eq!(
            planned_read(&ledger, &run, &baseline, 12),
            Some(ToolCall::Search {
                query: "fn resolve".into(),
                path: Some("src".into()),
            }),
        );
        let mut unrelated = ToolResult::new(
            ToolStatus::Ok,
            "src/handlers.rs sha256=current\n12 | fn another_handler() {}\n",
        );
        unrelated.file_read_sha256 = Some(Box::new(crate::ports::FileReadDigest("current".into())));
        ledger.history.push(exchange(
            ToolCall::ReadFile {
                path: "src/handlers.rs".into(),
                start_line: Some(12),
                end_line: Some(12),
            },
            Effect::ReadOnly,
            unrelated,
        ));
        ledger.history.push(exchange(
            ToolCall::Search {
                query: "resolve".into(),
                path: Some("src".into()),
            },
            Effect::ReadOnly,
            ToolResult::new(
                ToolStatus::Ok,
                "Matches: 3. Limited: false.\nsrc/dispatch.rs:21:Self::resolve(input)\nsrc/handlers.rs:399:    fn resolve(input: &str) {\nsrc/handlers.rs:490:    fn resolve_alias(input: &str) {",
            ),
        ));
        let read = ToolCall::ReadFile {
            path: "src/handlers.rs".into(),
            start_line: Some(395),
            end_line: Some(471),
        };
        assert_eq!(
            planned_read(&ledger, &run, &baseline, 12),
            Some(read.clone())
        );
        ledger.history.push(exchange(
            read,
            Effect::ReadOnly,
            ToolResult::new(ToolStatus::Error, "read failed"),
        ));
        assert_eq!(planned_read(&ledger, &run, &baseline, 12), None);
    }
}
