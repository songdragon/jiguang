use std::{collections::BTreeSet, path::Path};

use crate::{
    ports::{Artifact, TextReplacement, ToolCall, ToolExchange, ToolResult, ToolStatus},
    task::Task,
};

use super::{Cause, DiagnosticRepair, assertion::numbered_row, compiler_location};

pub(super) const MODULE_PREFIX_LINES: usize = 32;

pub(super) enum Kind {
    MissingFields,
    ArityMismatch { changed_call: Option<ChangedCall> },
    GroupedArguments(GroupedCall),
    ArgumentTypeMismatch,
    MissingMethod { receiver: String },
    UnresolvedNames { last_line: usize },
}

pub(super) struct ChangedCall {
    pub(super) line: usize,
    pub(super) new_text: Option<String>,
}

pub(super) struct GroupedCall {
    caller: String,
    call_line: usize,
    type_line: usize,
    invocation: String,
    type_literal: String,
}

impl GroupedCall {
    pub(super) fn read(&self) -> ToolCall {
        ToolCall::ReadFile {
            path: self.caller.clone(),
            start_line: Some(self.call_line.saturating_sub(2).max(1)),
            end_line: Some(self.type_line.saturating_add(12)),
        }
    }

    pub(super) fn observed_source<'a>(&self, history: &'a [ToolExchange]) -> Option<&'a str> {
        history.iter().rev().find_map(|entry| {
            let source = source_at(entry, &self.caller, self.call_line, None)?;
            let observes = |location, expected: &str| {
                source
                    .lines()
                    .filter_map(numbered_row)
                    .any(|(line, code)| line == location && code.trim_start().starts_with(expected))
            };
            (observes(self.call_line, &self.invocation)
                && observes(self.type_line, &self.type_literal))
            .then_some(source)
        })
    }
}

impl Kind {
    pub(super) fn edit_guidance(&self) -> &'static str {
        match self {
            Self::MissingFields => {
                "Bind the missing fields and preserve the behavior required by the task. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::ArityMismatch {
                changed_call:
                    Some(ChangedCall {
                        new_text: Some(_), ..
                    }),
            } => {
                "Keep the original shared signature and behavior for unchanged callers when possible. If the changed caller needs extra inputs, give it a separate helper with a distinct name. Submit one edit_file call with the displayed integer version_id and an edits array. Use a separate object with string old and new fields for each changed range. The runtime reruns compile."
            }
            Self::ArityMismatch { .. } => {
                "Reconcile the reported callers and the function definition while delivering the task's required behavior. Preserve shared callers and their behavior. When restoring a shared signature, give the changed caller a working implementation of its required behavior in the same edit. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::GroupedArguments(_) => {
                "The caller has already grouped its options. Define the missing options type and adapt the function in the indicated file to accept and use it. Match every field and the argument order shown in the current caller, which is read-only evidence. Preserve existing behavior and the task's defaults. Use one edit_file call with exact observed source. The runtime reruns compile."
            }
            Self::ArgumentTypeMismatch => {
                "Reconcile the argument type with the call shown in the diagnostic. Trace the argument through the implementation against the original contract, including where validation, selection and ordering are stated. Repair type and resulting behavior in the target file. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::MissingMethod { .. } => {
                "Implement the missing method on the shown type. Use the original task and call site to determine its behavior. Reuse the storage or data access conventions in the observed source. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::UnresolvedNames { .. } => {
                "Resolve each diagnosed missing name. For a name that is still used, include its actual definition or binding in the same edit. A renamed call requires a definition too. Preserve the task's required behavior. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
        }
    }

    pub(super) fn unresolved_end(&self) -> Option<usize> {
        match self {
            Self::UnresolvedNames { last_line } => Some(*last_line),
            _ => None,
        }
    }
}

pub(super) fn from_failure(
    task: &Task,
    proof_index: usize,
    output: &str,
    history_before_check: &[ToolExchange],
) -> Option<DiagnosticRepair> {
    let mut lines = output.lines();
    let description = lines.find(|line| line.starts_with("error[E"))?;
    if matches!(description.get(..12), Some("error[E0422]" | "error[E0061]"))
        && let Some(repair) = grouped_call_repair(task, proof_index, output, history_before_check)
    {
        return Some(repair);
    }
    if description.starts_with("error[E0425]: cannot find ") {
        return unresolved_names(task, proof_index, output, history_before_check);
    }
    let (caller, call_line) = compiler_location(lines.next()?)?;
    let arity = description.starts_with("error[E0061]: ");
    let multiple = lines.clone().any(|line| line.starts_with("error[E"));
    if !task.names_path(caller) || (!arity && multiple) {
        return None;
    }
    let edits = || {
        history_before_check
            .iter()
            .flat_map(ToolExchange::confirmed_file_edits)
            .filter(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
    };
    let (kind, path, line, diagnostic) = if missing_fields(description) {
        if !edits().any(|edit| edit.path.ends_with(".rs")) {
            return None;
        }
        (
            Kind::MissingFields,
            caller,
            call_line,
            description.to_owned(),
        )
    } else {
        if !edits().any(|edit| Path::new(&edit.path) == caller) {
            return None;
        }
        if arity {
            let (path, line, diagnostic) = arity_definition(output, description, caller)?;
            let callee = reported_arity_function(output, line);
            let changed_call = multiple
                .then(|| changed_call_site(history_before_check, path, callee))
                .flatten()
                .or_else(|| {
                    (caller == path && call_line != line).then_some(ChangedCall {
                        line: call_line,
                        new_text: None,
                    })
                });
            (Kind::ArityMismatch { changed_call }, path, line, diagnostic)
        } else {
            related_definition(task, description, lines, history_before_check)?
        }
    };
    if !task.names_path(path) {
        return None;
    }
    Some(DiagnosticRepair {
        path: path.to_str()?.into(),
        hunk_line: line,
        diagnostic,
        proof_index,
        cause: Cause::CompilerSite(kind),
    })
}

fn grouped_call_repair(
    task: &Task,
    proof_index: usize,
    output: &str,
    history: &[ToolExchange],
) -> Option<DiagnosticRepair> {
    let mut blocks = output.split_once("error[")?.1.split("\nerror[");
    let first = blocks.next()?;
    let second = blocks.next()?;
    if blocks.next().is_some() {
        return None;
    }
    let (missing, arity) = if first.starts_with("E0422]: ") {
        (first, second)
    } else {
        (second, first)
    };
    let mut missing = missing.lines();
    let missing_type = missing
        .next()?
        .strip_prefix("E0422]: cannot find struct, variant or union type `")?;
    let (name, module) = missing_type.split_once("` in module `")?;
    let module = module.strip_suffix('`')?;
    let (caller, type_line) = compiler_location(missing.next()?)?;
    let mut arity_rows = arity.lines();
    let description = arity_rows.next()?.strip_prefix("E0061]: ")?;
    let (call_path, call_line) = compiler_location(arity_rows.next()?)?;
    let (definition, line, diagnostic) = reported_definition(description, arity_rows)?;
    if !is_rust_name(name)
        || !is_rust_name(module)
        || definition.file_stem()?.to_str()? != module
        || caller != call_path
        || caller == definition
        || !(call_line..=call_line.saturating_add(16)).contains(&type_line)
        || !task.names_path(caller)
        || !task.names_path(definition)
        || !super::super::early_checks::wrote_path(history, caller)
    {
        return None;
    }
    let function = reported_arity_function(arity, line)?;
    let caller = GroupedCall {
        caller: caller.to_str()?.into(),
        call_line,
        type_line,
        invocation: format!("{module}::{function}("),
        type_literal: format!("{module}::{name} {{"),
    };
    Some(DiagnosticRepair {
        path: definition.to_str()?.into(),
        hunk_line: line,
        diagnostic: format!("Missing type {module}::{name} at the current call. {diagnostic}"),
        proof_index,
        cause: Cause::CompilerSite(Kind::GroupedArguments(caller)),
    })
}

pub(super) fn omitted_stderr(failure: &ToolExchange) -> Option<&Artifact> {
    if !failure
        .result
        .output
        .contains("\nstderr:\n[earlier output omitted]\n")
    {
        return None;
    }
    let [_, stderr] = failure.result.artifacts.as_slice() else {
        return None;
    };
    (!stderr.truncated && stderr.bytes != 0).then_some(stderr)
}

const STDERR_PAGE_LINES: usize = 500;
const MAX_STDERR_PAGES: usize = 32;
const TRUNCATED_PREVIEW: &str = "\n[preview truncated]";

pub(super) enum StderrRecovery {
    Read(ToolCall),
    Complete(String),
    Unavailable,
}

fn stderr_read(artifact: &Artifact, start: usize) -> ToolCall {
    ToolCall::ReadArtifact {
        id: artifact.id.clone(),
        start_line: Some(start),
        end_line: Some(start.saturating_add(STDERR_PAGE_LINES - 1)),
    }
}

pub(super) fn recover_stderr(artifact: &Artifact, history: &[ToolExchange]) -> StderrRecovery {
    if artifact.truncated || artifact.bytes == 0 {
        return StderrRecovery::Unavailable;
    }
    let mut log = String::new();
    let mut start = 1;
    for _ in 0..MAX_STDERR_PAGES {
        let read = stderr_read(artifact, start);
        let Some(observation) = history.iter().rfind(|entry| entry.intent.call == read) else {
            return StderrRecovery::Read(read);
        };
        let result = &observation.result;
        let Some(next) = append_stderr_page(result, start, &mut log) else {
            return StderrRecovery::Unavailable;
        };
        let cursor = result
            .file_read_page
            .as_ref()
            .and_then(|page| page.next_start_line);
        if log.len() == artifact.bytes && cursor.is_none() {
            return StderrRecovery::Complete(log);
        }
        // For older receipts, infer progress only from a full, contiguous range.
        let can_continue = cursor.is_some()
            || (result.file_read_page.is_none() && next - start == STDERR_PAGE_LINES);
        if log.len() >= artifact.bytes || !log.ends_with('\n') || !can_continue {
            return StderrRecovery::Unavailable;
        }
        start = next;
    }
    StderrRecovery::Unavailable
}

fn append_stderr_page(result: &ToolResult, start: usize, log: &mut String) -> Option<usize> {
    if result.status != ToolStatus::Ok {
        return None;
    }
    let page = result.file_read_page.as_deref();
    let prefix = result.output.strip_suffix(TRUNCATED_PREVIEW);
    if prefix.is_some() && page.and_then(|page| page.next_start_line).is_none() {
        return None;
    }
    let rows = prefix.unwrap_or(&result.output);
    let mut next = start;
    for row in rows.split_inclusive('\n') {
        let (number, text) = numbered_row(row)?;
        (number == next).then_some(())?;
        log.push_str(text);
        next += 1;
    }
    (next > start
        && next - start <= STDERR_PAGE_LINES
        && page.is_none_or(|page| {
            page.oversized_line.is_none()
                && page.first_line == start
                && page.last_complete_line == Some(next - 1)
                && page.next_start_line.is_none_or(|cursor| cursor == next)
        }))
    .then_some(next)
}

pub(super) fn validate_caller_update(
    edits: &[TextReplacement],
    definition: &str,
    caller: &str,
) -> Result<(), &'static str> {
    let changes_line = |edit: &TextReplacement, line: &str| {
        edit.old.lines().any(|row| row.trim() == line)
            && !edit.new.lines().any(|row| row.trim() == line)
    };
    if edits.iter().any(|edit| changes_line(edit, definition))
        && !edits.iter().any(|edit| changes_line(edit, caller))
    {
        return Err(
            "The proposed edit changes the shared signature and leaves the observed changed caller intact. Update the caller and the definition together.",
        );
    }
    Ok(())
}

fn arity_definition<'a>(
    output: &'a str,
    description: &str,
    caller: &Path,
) -> Option<(&'a Path, usize, String)> {
    if output
        .lines()
        .any(|line| line.starts_with("error:") && !line.starts_with("error: could not compile "))
    {
        return None;
    }
    let header = description.strip_prefix("error[")?;
    let mut blocks = output.split_once("error[")?.1.split("\nerror[");
    let mut first = blocks.next()?.lines();
    if first.next()? != header {
        return None;
    }
    let (definition, line, mut diagnostic) = reported_definition(description, first)?;
    let mut callers = BTreeSet::new();
    for block in blocks {
        let mut rows = block.lines();
        if rows.next()? != header {
            return None;
        }
        let (path, call_line) = compiler_location(rows.next()?)?;
        let (target, target_line, _) = reported_definition(description, rows)?;
        if path != caller || (target, target_line) != (definition, line) {
            return None;
        }
        callers.insert(call_line);
        if callers.len() > 8 {
            return None;
        }
    }
    for call_line in callers {
        use std::fmt::Write as _;
        let _ = write!(
            diagnostic,
            "\nSame arity error at {}:{call_line}",
            caller.display()
        );
    }
    Some((definition, line, diagnostic))
}

fn reported_arity_function(output: &str, line: usize) -> Option<&str> {
    let (_, definition) = output.split_once("note: function defined here")?;
    let (_, declaration) = definition
        .lines()
        .take(5)
        .filter_map(|row| numbered_row(row.trim_start()))
        .find(|(number, _)| *number == line)?;
    let (_, declaration) = declaration.split_once("fn ")?;
    let (name, _) = declaration.split_once('(')?;
    is_rust_name(name).then_some(name)
}

fn changed_call_site(
    history: &[ToolExchange],
    path: &Path,
    callee: Option<&str>,
) -> Option<ChangedCall> {
    let recent_edits = history.iter().enumerate().rev().filter(|(_, entry)| {
        entry
            .confirmed_file_edits()
            .iter()
            .any(|change| Path::new(&change.path) == path)
    });
    // A signature-only repair can leave the changed caller from an earlier edit.
    // The current source still has to contain the caller before using it as evidence.
    let limit = if callee.is_some() { 8 } else { 1 };
    recent_edits
        .take(limit)
        .find_map(|(index, entry)| changed_call_from_edit(&history[..index], entry, callee))
}

fn changed_call_from_edit(
    earlier: &[ToolExchange],
    entry: &ToolExchange,
    callee: Option<&str>,
) -> Option<ChangedCall> {
    let change = entry.confirmed_single_file_edit()?;
    let ToolCall::EditFile { edits, .. } = &entry.intent.call else {
        return None;
    };
    let mut calls = edits.iter().filter(|edit| {
        edit.old.lines().count() == 1
            && edit.old.contains('(')
            && edit.new.lines().count() == 1
            && callee.is_none_or(|name| {
                !edit.new.contains("fn ")
                    && identifier_occurrences(&edit.new, name)
                        .any(|(_, after)| after.trim_start().starts_with('('))
            })
    });
    let call = calls.next()?;
    if calls.next().is_some() || call.new.len() > 256 {
        return None;
    }
    let mut matches = BTreeSet::new();
    let digest = change.before.as_deref()?;
    for source in earlier
        .iter()
        .filter_map(|entry| super::assertion::observed_source(entry, &change.path, digest))
    {
        matches.extend(
            source
                .lines()
                .filter_map(numbered_row)
                .filter_map(|(line, text)| (text.trim() == call.old.trim()).then_some(line)),
        );
    }
    let line = *matches.first()?;
    (matches.len() == 1).then(|| ChangedCall {
        line,
        new_text: Some(call.new.trim().to_owned()),
    })
}

fn unresolved_names(
    task: &Task,
    proof_index: usize,
    output: &str,
    history: &[ToolExchange],
) -> Option<DiagnosticRepair> {
    let (path, first_line, last_line, diagnostic) = unresolved_sites(output)?;
    if !task.names_path(path) || !super::super::early_checks::wrote_path(history, path) {
        return None;
    }
    Some(DiagnosticRepair {
        path: path.to_str()?.to_owned(),
        hunk_line: first_line,
        diagnostic,
        proof_index,
        cause: Cause::CompilerSite(Kind::UnresolvedNames { last_line }),
    })
}

fn unresolved_sites(output: &str) -> Option<(&Path, usize, usize, String)> {
    let mut rows = output.lines();
    let mut sites = Vec::new();
    while let Some(description) = rows.next() {
        if !description.starts_with("error:") && !description.starts_with("error[E") {
            continue;
        }
        if description.starts_with("error: could not compile ") {
            continue;
        }
        if !description.starts_with("error[E0425]: cannot find ") {
            return None;
        }
        let (path, line) = compiler_location(rows.next()?)?;
        sites.push((path, line, description));
    }
    sites.sort_unstable_by_key(|(_, line, _)| *line);
    let (path, first_line, _) = *sites.first()?;
    let (_, last_line, _) = *sites.last()?;
    if last_line - first_line > 80 || sites.iter().any(|(file, _, _)| *file != path) {
        return None;
    }
    let diagnostic = sites
        .into_iter()
        .map(|(path, line, description)| format!("{}:{line}: {description}", path.display()))
        .collect::<Vec<_>>()
        .join("\n");
    Some((path, first_line, last_line, diagnostic))
}

fn related_definition<'a>(
    task: &Task,
    description: &'a str,
    lines: impl Iterator<Item = &'a str> + Clone,
    history: &'a [ToolExchange],
) -> Option<(Kind, &'a Path, usize, String)> {
    if let Some(kind) = argument_mismatch(description, lines.clone()) {
        let (callee, line, diagnostic) = reported_definition(description, lines)?;
        return Some((kind, callee, line, diagnostic));
    }
    let receiver = missing_method_receiver(description)?;
    if lines.clone().any(|line| {
        line.contains("implemented but not in scope")
            || line.contains("trait bounds were not satisfied")
    }) {
        return None;
    }
    let (path, line) = observed_impl(task, history, receiver)?;
    let diagnostic = std::iter::once(description)
        .chain(lines.take(5).filter(|line| line.len() <= 250))
        .collect::<Vec<_>>()
        .join("\n");
    Some((
        Kind::MissingMethod {
            receiver: receiver.into(),
        },
        path,
        line,
        diagnostic,
    ))
}

fn argument_mismatch<'a>(description: &str, lines: impl Iterator<Item = &'a str>) -> Option<Kind> {
    (description == "error[E0308]: mismatched types"
        && lines.take(10).any(|line| {
            line.contains("arguments to this method are incorrect")
                || line.contains("arguments to this function are incorrect")
        }))
    .then_some(Kind::ArgumentTypeMismatch)
}

fn missing_fields(description: &str) -> bool {
    description
        .strip_prefix("error[E0027]: pattern does not mention field")
        .is_some_and(|fields| {
            fields.len() <= 256 && (fields.starts_with(" `") || fields.starts_with("s `"))
        })
}

pub(in crate::run) fn missing_pattern_diagnostic(log: &str) -> Option<&str> {
    let start = log.find("error[E0027]: pattern does not mention field")?;
    let diagnostic = &log[start..];
    let end = diagnostic
        .find("\nhelp:")
        .or_else(|| diagnostic.find("\n\n"))
        .unwrap_or(diagnostic.len());
    let excerpt = &diagnostic[..end];
    let header = excerpt.lines().next()?;
    if excerpt.len() > 768 || !missing_fields(header) {
        return None;
    }
    let mut errors = log.lines().filter(|line| line.starts_with("error[E"));
    (errors.next()? == header && errors.next().is_none()).then_some(excerpt)
}

pub(in crate::run) fn missing_pattern_site(log: &str) -> Option<(&Path, &str)> {
    let excerpt = missing_pattern_diagnostic(log)?;
    let mut lines = excerpt.lines().skip(1);
    let (path, target) = compiler_location(lines.next()?)?;
    let (_, source) = lines
        .filter_map(numbered_row)
        .find(|(line, _)| *line == target)?;
    let source = source.trim_start();
    let (owner, pattern) = source
        .strip_prefix('/')
        .unwrap_or(source)
        .trim_start()
        .split_once("::")?;
    if !is_rust_name(owner) {
        return None;
    }
    let name = pattern.strip_suffix(" {")?;
    (is_rust_name(name) && name.as_bytes().first().is_some_and(u8::is_ascii_uppercase))
        .then_some((path, pattern))
}

pub(super) fn validate_unresolved_edits(
    diagnostic: &str,
    edits: &[TextReplacement],
) -> Result<(), &'static str> {
    let unresolved: Vec<_> = diagnostic
        .lines()
        .filter_map(|line| {
            let (_, broken) = line.split_once("error[E0425]: cannot find ")?;
            let (kind, tail) = broken.split_once(" `")?;
            let (name, _) = tail.split_once('`')?;
            (matches!(kind, "function" | "value") && is_rust_name(name)).then_some(name)
        })
        .collect();
    let changed: Vec<_> = edits
        .iter()
        .map(|edit| {
            (
                code_without_comments(&edit.old),
                code_without_comments(&edit.new),
            )
        })
        .filter(|(old, new)| old != new)
        .collect();
    if changed.is_empty() {
        return Err(
            "Whitespace and comments leave the reported compiler failure unresolved. Supply the code for a definition or a complete replacement.",
        );
    }
    if unresolved.iter().any(|name| {
        changed.iter().any(|(old, _)| uses_bare_name(old, name))
            && changed.iter().any(|(_, new)| uses_bare_name(new, name))
            && !changed.iter().any(|(_, new)| adds_binding(new, name))
    }) {
        return Err(
            "The proposed change leaves a reported missing name in a call. Add its definition or binding in the same edit, or replace that use with complete code grounded in the observed source.",
        );
    }
    Ok(())
}

fn uses_bare_name(code: &str, name: &str) -> bool {
    identifier_occurrences(code, name)
        .any(|(before, _)| !before.trim_end().ends_with("::") && !before.trim_end().ends_with('.'))
}

fn identifier_occurrences<'a>(
    code: &'a str,
    name: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let inside_name = |ch: char| ch.is_alphanumeric() || ch == '_';
    code.match_indices(name).filter_map(move |(index, word)| {
        let before = &code[..index];
        let after = &code[index + word.len()..];
        (!before.chars().next_back().is_some_and(inside_name)
            && !after.chars().next().is_some_and(inside_name))
        .then_some((before, after))
    })
}

fn adds_binding(code: &str, name: &str) -> bool {
    identifier_occurrences(code, name).any(|(before, after)| {
        let mut prefix = before.split_whitespace().rev();
        let keyword = match prefix.next() {
            Some("mut") => prefix.next(),
            other => other,
        };
        let declaration = matches!(keyword, Some("fn" | "let" | "const" | "static"));
        let parameter = before.trim_end().ends_with(['(', ','])
            && after.trim_start().starts_with(':')
            && !after.trim_start().starts_with("::");
        let line = before.rsplit('\n').next().unwrap_or_default().trim();
        declaration || parameter || line.starts_with("use ") || line.starts_with("pub use ")
    })
}

fn code_without_comments(source: &str) -> String {
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_rust_name(word: &str) -> bool {
    let mut bytes = word.bytes();
    word.len() <= 100
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn missing_method_receiver(description: &str) -> Option<&str> {
    let (_, receiver) = description
        .strip_prefix("error[E0599]: no method named `")?
        .split_once("` found for reference `&")?;
    let receiver = receiver.strip_suffix("` in the current scope")?;
    is_rust_name(receiver).then_some(receiver)
}

fn observed_impl<'a>(
    task: &Task,
    history: &'a [ToolExchange],
    receiver: &str,
) -> Option<(&'a Path, usize)> {
    let declaration = format!("impl {receiver} {{");
    let mut locations = BTreeSet::new();
    for entry in history {
        let Some((path, _)) = entry.file_version() else {
            continue;
        };
        let path = Path::new(path);
        if !matches!(entry.intent.call, ToolCall::ReadFile { .. })
            || path.extension().is_none_or(|ext| ext != "rs")
            || !task.names_path(path)
        {
            continue;
        }
        locations.extend(
            entry
                .result
                .output
                .lines()
                .filter_map(numbered_row)
                .filter_map(|(line, text)| (text.trim() == declaration).then_some((path, line))),
        );
    }
    let mut sites = locations.into_iter();
    let site = sites.next()?;
    sites.next().is_none().then_some(site)
}

fn reported_definition<'a>(
    description: &str,
    lines: impl Iterator<Item = &'a str>,
) -> Option<(&'a Path, usize, String)> {
    let mut lines = lines;
    let mut diagnostic = String::from(description);
    for (index, line) in lines.by_ref().enumerate() {
        if matches!(
            line.trim(),
            "note: function defined here" | "note: method defined here"
        ) {
            let (path, line) = compiler_location(lines.next()?)?;
            return Some((path, line, diagnostic));
        }
        if index < 9 && line.len() <= 200 {
            diagnostic.push('\n');
            diagnostic.push_str(line);
        }
    }
    None
}

pub(super) fn source_at<'a>(
    entry: &'a ToolExchange,
    path: &str,
    line: usize,
    kind: Option<&Kind>,
) -> Option<&'a str> {
    let (observed_path, _) = entry.file_version()?;
    let (_, source) = entry.result.output.split_once('\n')?;
    let last_site_visible = kind.and_then(Kind::unresolved_end).is_none_or(|end| {
        source
            .lines()
            .filter_map(numbered_row)
            .any(|(number, _)| number == end)
    });
    (observed_path == path
        && matches!(entry.intent.call, ToolCall::ReadFile { .. })
        && !source.ends_with("[preview truncated]")
        && last_site_visible
        && source
            .lines()
            .filter_map(numbered_row)
            .any(|(number, text)| {
                number == line
                    && match kind {
                        Some(Kind::MissingMethod { receiver }) => {
                            text.trim() == format!("impl {receiver} {{")
                        }
                        _ => true,
                    }
            }))
    .then_some(source)
}

pub(super) fn related_source<'a>(
    history: &'a [ToolExchange],
    path: &str,
    version: usize,
    implementation: usize,
) -> Option<&'a str> {
    let (_, digest) = history.get(version.checked_sub(1)?)?.file_version()?;
    history.iter().rev().find_map(|entry| {
        let ToolCall::ReadFile {
            start_line: Some(start),
            ..
        } = &entry.intent.call
        else {
            return None;
        };
        (entry.file_version() == Some((path, digest))
            && *start > implementation.saturating_add(36))
        .then_some(())?;
        let (_, source) = entry.result.output.split_once('\n')?;
        let end = source.len().min(2304);
        let boundary = source.as_bytes()[..end]
            .iter()
            .rposition(|byte| *byte == b'\n')?;
        Some(&source[..boundary])
    })
}

pub(super) fn module_source<'a>(
    history: &'a [ToolExchange],
    path: &str,
    digest: &str,
) -> Option<&'a str> {
    history.iter().rev().find_map(|entry| {
        let source = super::assertion::observed_source(entry, path, digest)?;
        if !source.starts_with("1 | ") {
            return None;
        }
        let end = source.len().min(2000);
        let boundary = source.as_bytes()[..end]
            .iter()
            .rposition(|byte| *byte == b'\n')?;
        Some(&source[..boundary])
    })
}

#[cfg(test)]
mod tests {
    use crate::ports::{Effect, FileReadPage, ToolIntent};

    use super::*;

    fn stderr_exchange(artifact: &Artifact, start: usize, result: ToolResult) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: format!("read-{start}"),
                batch_id: None,
                call: stderr_read(artifact, start),
                effect: Effect::ReadOnly,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn compiler_artifact_must_be_complete_and_match_the_recorded_byte_count() {
        let log = "error[E0061]: missing argument\n  --> src/tool.rs:20:5\n";
        let artifact = Artifact {
            id: "stderr".into(),
            bytes: log.len(),
            truncated: false,
        };
        let exchange =
            |output| stderr_exchange(&artifact, 1, ToolResult::new(ToolStatus::Ok, output));
        let numbered = "1 | error[E0061]: missing argument\n2 |   --> src/tool.rs:20:5\n";
        assert!(matches!(recover_stderr(&artifact, &[exchange(numbered)]),
            StderrRecovery::Complete(recovered) if recovered == log));
        for invalid in [
            "1 | error[E0061]: missing argument\n",
            "1 | error[E0061]: missing argument\n3 |   --> src/tool.rs:20:5\n",
            "1 | error[E0061]: missing argument\n2 |   --> src/tool.rs:20:5\n3 | extra\n",
        ] {
            assert!(matches!(
                recover_stderr(&artifact, &[exchange(invalid)]),
                StderrRecovery::Unavailable
            ));
        }
    }

    #[test]
    fn compiler_stderr_follows_only_the_current_contiguous_page_receipt() {
        let artifact = Artifact {
            id: "stderr".into(),
            bytes: "first\nlast".len(),
            truncated: false,
        };
        let mut first = ToolResult::new(ToolStatus::Ok, "1 | first\n\n[preview truncated]");
        first.file_read_page = Some(Box::new(FileReadPage {
            first_line: 1,
            last_complete_line: Some(1),
            next_start_line: Some(2),
            oversized_line: None,
        }));
        let last = || stderr_exchange(&artifact, 2, ToolResult::new(ToolStatus::Ok, "2 | last"));
        assert!(
            matches!(recover_stderr(&artifact, &[stderr_exchange(&artifact, 1, first.clone())]),
            StderrRecovery::Read(call) if call == stderr_read(&artifact, 2))
        );
        assert!(
            matches!(recover_stderr(&artifact, &[stderr_exchange(&artifact, 1, first.clone()), last()]),
            StderrRecovery::Complete(log) if log == "first\nlast")
        );

        let receipt = first.file_read_page.as_deref().unwrap().clone();
        for invalid in [
            FileReadPage {
                next_start_line: Some(3),
                ..receipt.clone()
            },
            FileReadPage {
                oversized_line: Some(1),
                ..receipt
            },
        ] {
            first.file_read_page = Some(Box::new(invalid));
            assert!(matches!(
                recover_stderr(
                    &artifact,
                    &[stderr_exchange(&artifact, 1, first.clone()), last()]
                ),
                StderrRecovery::Unavailable
            ));
        }
        let failed = ToolResult::new(ToolStatus::Error, "unavailable");
        assert!(matches!(
            recover_stderr(&artifact, &[stderr_exchange(&artifact, 1, failed), last()]),
            StderrRecovery::Unavailable
        ));
    }

    #[test]
    fn compiler_stderr_accepts_explicit_page_receipts_and_proves_eof_by_bytes() {
        let artifact = Artifact {
            id: "stderr".into(),
            bytes: "first\nlast".len(),
            truncated: false,
        };
        let result = |start, text, cursor| {
            let mut result = ToolResult::new(ToolStatus::Ok, text);
            result.file_read_page = Some(Box::new(FileReadPage {
                first_line: start,
                last_complete_line: Some(start),
                next_start_line: cursor,
                oversized_line: None,
            }));
            stderr_exchange(&artifact, start, result)
        };
        let first = result(1, "1 | first\n", Some(2));
        let last = result(2, "2 | last", None);
        assert!(matches!(recover_stderr(&artifact, &[first.clone(), last]),
            StderrRecovery::Complete(log) if log == "first\nlast"));
        for invalid in [
            result(1, "1 | first\n", None),
            result(1, "1 | first\n", Some(3)),
        ] {
            assert!(matches!(
                recover_stderr(&artifact, &[invalid]),
                StderrRecovery::Unavailable
            ));
        }
    }

    #[test]
    fn compiler_stderr_can_continue_after_a_full_explicit_range_without_a_cursor() {
        use std::fmt::Write;

        let log = "line\n".repeat(STDERR_PAGE_LINES + 1);
        let artifact = Artifact {
            id: "stderr".into(),
            bytes: log.len(),
            truncated: false,
        };
        let mut numbered = String::new();
        for number in 1..=STDERR_PAGE_LINES {
            writeln!(numbered, "{number} | line").unwrap();
        }
        let first = stderr_exchange(&artifact, 1, ToolResult::new(ToolStatus::Ok, numbered));
        let next = STDERR_PAGE_LINES + 1;
        assert!(
            matches!(recover_stderr(&artifact, std::slice::from_ref(&first)),
            StderrRecovery::Read(call) if call == stderr_read(&artifact, next))
        );
        let last = stderr_exchange(
            &artifact,
            next,
            ToolResult::new(ToolStatus::Ok, format!("{next} | line\n")),
        );
        assert!(matches!(recover_stderr(&artifact, &[first, last]),
            StderrRecovery::Complete(recovered) if recovered == log));
    }

    #[test]
    fn shared_arity_repair_rejects_a_signature_change_that_leaves_the_changed_caller() {
        let definition = "fn preview(text: &str, wanted: Option<&str>) -> String {";
        let caller = "preview(text, Some(query))";
        let signature_only = TextReplacement {
            old: format!("{definition}\n    body()\n}}"),
            new: "fn preview(text: &str) -> String {\n    body()\n}".into(),
        };
        let new_caller = TextReplacement {
            old: format!("    {caller}"),
            new: "    matched_preview(text, query)".into(),
        };
        assert!(
            validate_caller_update(std::slice::from_ref(&signature_only), definition, caller)
                .is_err()
        );
        assert!(
            validate_caller_update(std::slice::from_ref(&new_caller), definition, caller).is_ok()
        );
        assert!(validate_caller_update(&[signature_only, new_caller], definition, caller).is_ok());
    }

    #[test]
    fn groups_arity_errors_only_when_the_compiler_points_to_one_definition() {
        let header = "error[E0061]: this function takes 3 arguments but 2 arguments were supplied";
        let diagnostic = |caller, definition| {
            format!(
                "{header}\n  --> src/tool.rs:{caller}:5\n    |\nnote: function defined here\n  --> src/tool.rs:{definition}:4"
            )
        };
        let first = diagnostic(20, 90);
        let second = diagnostic(63, 90);
        let combined = format!("{first}\n\n{second}\nerror: could not compile `tool`");
        let caller = Path::new("src/tool.rs");
        let (path, line, summary) = arity_definition(&combined, header, caller).unwrap();
        assert_eq!((path, line), (caller, 90));
        assert!(summary.contains("src/tool.rs:20"));
        assert!(summary.contains("src/tool.rs:63"));

        let mixed = format!("{first}\n{}", diagnostic(63, 110));
        assert!(arity_definition(&mixed, header, caller).is_none());
        let unrelated = format!("{combined}\nerror[E0599]: unknown method");
        assert!(arity_definition(&unrelated, header, caller).is_none());
        let outside = combined.replace("src/tool.rs:63", "src/other.rs:63");
        assert!(arity_definition(&outside, header, caller).is_none());
    }

    #[test]
    fn groups_missing_options_type_and_arity_only_for_the_same_call() {
        use crate::ports::{Effect, FileChange, ToolIntent, ToolResult};

        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Update `src/commands.rs` and `src/handler.rs`.".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let history = [ToolExchange {
            intent: ToolIntent {
                execution_id: "caller-edit".into(),
                batch_id: None,
                call: ToolCall::EditFile {
                    path: "src/commands.rs".into(),
                    version_id: 1,
                    edits: vec![],
                },
                effect: Effect::Files(vec![FileChange {
                    path: "src/commands.rs".into(),
                    before: Some("before".into()),
                    after: "after".into(),
                    preserve_displaced: true,
                }]),
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, ""),
        }];
        let output = concat!(
            "error[E0422]: cannot find struct, variant or union type `Options` in module `handler`\n",
            "  --> src/commands.rs:23:11\n",
            "error[E0061]: wrong number of arguments\n",
            "  --> src/commands.rs:20:5\n",
            "note: function defined here\n",
            "  --> src/handler.rs:10:12\n",
            " 10 | pub fn run(\n",
        );
        let repair = from_failure(&task, 1, output, &history).unwrap();
        let Cause::CompilerSite(Kind::GroupedArguments(caller)) = repair.cause else {
            panic!("Expected a grouped argument repair.");
        };
        assert_eq!(repair.path, "src/handler.rs");
        assert_eq!(caller.invocation, "handler::run(");
        assert_eq!(caller.type_literal, "handler::Options {");
        for mismatch in [
            output.replace("commands.rs:23", "commands.rs:55"),
            output.replace("module `handler`", "module `other`"),
            output.replace("commands.rs:23", "other.rs:23"),
            format!("{output}\nerror[E0599]: unrelated diagnostic"),
        ] {
            assert!(from_failure(&task, 1, &mismatch, &history).is_none());
        }
        assert!(from_failure(&task, 1, output, &[]).is_none());
    }

    #[test]
    fn compact_pattern_failure_retains_the_reported_cli_variant() {
        let source = concat!(
            "build\nerror[E0027]: pattern does not mention fields `run_id`, `limit`\n",
            "   --> src/commands.rs:200:9\n",
            "    |\n200 | /         Action::Status {\n",
            "201 | |             task,\n",
            "    | |_________^ missing fields `run_id`, `limit`\n",
            "help: include the missing fields in the pattern\n",
        );
        let compact = missing_pattern_diagnostic(source).unwrap();
        let site = Some((Path::new("src/commands.rs"), "Status {"));
        assert_eq!(missing_pattern_site(source), site);
        assert_eq!(missing_pattern_site(compact), site);
        assert!(!compact.contains("help:"));
        let mixed = format!("error[E0425]: cannot find value `other`\n{source}");
        assert!(missing_pattern_site(&mixed).is_none());
    }

    #[test]
    fn call_only_edits_cannot_leave_reported_missing_names() {
        let diagnostic = concat!(
            "src/tool.rs:446: error[E0425]: cannot find function `render_match` in this scope\n",
            "src/tool.rs:446: error[E0425]: cannot find value `LIMIT` in this scope",
        );
        let rename = TextReplacement {
            old: "render_match(line, query, LIMIT)".into(),
            new: "render_preview(line, query, LIMIT)".into(),
        };
        let comment = TextReplacement {
            old: "check()?;".into(),
            new: "check()?;\n// Definition below".into(),
        };
        assert!(validate_unresolved_edits(diagnostic, std::slice::from_ref(&comment)).is_err());
        assert!(validate_unresolved_edits(diagnostic, &[rename.clone(), comment]).is_err());
        let fake_definition = TextReplacement {
            old: "return render_match(line, query, LIMIT);".into(),
            new: "let rendered = render_match(line, query, LIMIT);\nfn unused_placeholder() {}\nreturn rendered;".into(),
        };
        assert!(validate_unresolved_edits(diagnostic, &[fake_definition]).is_err());
        let correct_definitions = TextReplacement {
            old: "return render_match(line, query, LIMIT);".into(),
            new: "const LIMIT: usize = 512;\nfn render_match(line: &str, query: &str, limit: usize) -> String { make_preview(line, query, limit) }\nreturn render_match(line, query, LIMIT);".into(),
        };
        assert!(validate_unresolved_edits(diagnostic, &[correct_definitions]).is_ok());
        let binding = TextReplacement {
            old: "start();".into(),
            new: "start();\nlet LIMIT = 512;".into(),
        };
        assert!(validate_unresolved_edits(diagnostic, &[rename, binding]).is_ok());
        let replacement = TextReplacement {
            old: "render_match(line, query, LIMIT)".into(),
            new: "render_known(line, query, 512)".into(),
        };
        assert!(validate_unresolved_edits(diagnostic, &[replacement]).is_ok());
    }

    #[test]
    fn groups_unresolved_names_in_the_same_bounded_file_region() {
        let output = concat!(
            "[earlier output omitted]\n",
            "error[E0425]: cannot find value `LIMIT` in this scope\n",
            "  --> src/tool.rs:405:22\n",
            "error[E0425]: cannot find function `render` in this scope\n",
            "  --> src/tool.rs:477:21\n",
            "error: could not compile `tool` due to 3 previous errors"
        );
        let (path, first, last, diagnostic) = unresolved_sites(output).unwrap();
        assert_eq!((path, first, last), (Path::new("src/tool.rs"), 405, 477));
        assert!(diagnostic.contains("`render`"));
        assert!(unresolved_sites(&output.replace("477:21", "490:21")).is_none());
        assert!(unresolved_sites(&output.replace("src/tool.rs:477", "src/other.rs:477")).is_none());
        assert!(
            unresolved_sites(&output.replace(
                "error[E0425]: cannot find function",
                "error[E0308]: mismatched type"
            ))
            .is_none()
        );
    }
}
