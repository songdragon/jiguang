use std::{collections::BTreeSet, path::Path};

use crate::{
    ports::{TextReplacement, ToolCall, ToolExchange},
    task::Task,
};

use super::{Cause, DiagnosticRepair, assertion::numbered_row, compiler_location};

pub(super) const MODULE_PREFIX_LINES: usize = 32;

pub(super) enum Kind {
    MissingFields,
    ArityMismatch,
    ArgumentTypeMismatch,
    MissingMethod { receiver: String },
    UnresolvedNames { last_line: usize },
}

impl Kind {
    pub(super) fn edit_guidance(&self) -> &'static str {
        match self {
            Self::MissingFields => {
                "Bind the missing fields and preserve the behavior required by the task. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
            }
            Self::ArityMismatch => {
                "Reconcile the function definition with the call shown in the diagnostic and preserve the behavior required by the task. Use one edit_file call with exact observed source. The runtime reruns the registered compile check after the edit."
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
    failure: &ToolExchange,
    history_before_check: &[ToolExchange],
) -> Option<DiagnosticRepair> {
    let mut lines = failure.result.output.lines();
    let description = lines.find(|line| line.starts_with("error[E"))?;
    if description.starts_with("error[E0425]: cannot find ") {
        return unresolved_names(
            task,
            proof_index,
            &failure.result.output,
            history_before_check,
        );
    }
    let (caller, call_line) = compiler_location(lines.next()?)?;
    if !task.names_path(caller) || lines.clone().any(|line| line.starts_with("error[E")) {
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
        related_definition(task, description, lines, history_before_check)?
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
    if description.starts_with("error[E0061]: ") {
        return Some(Kind::ArityMismatch);
    }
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
    use super::*;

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
