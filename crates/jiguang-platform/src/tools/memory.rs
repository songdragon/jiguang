//! Workspace-scoped registration and publication of task memory.
use std::{fs, io::Write, path::Path};

use jiguang_core::{
    memory::{DocumentInput, DocumentReference, TaskMemory, valid_digest},
    ports::WorkControl,
};

use super::files;
use crate::{
    storage::artifacts::{persist_blob, sha256},
    workspace::Workspace,
};

pub fn register_documents(
    workspace: &Workspace,
    task_id: &str,
    documents: Vec<DocumentInput>,
    work: &WorkControl,
) -> Result<Vec<DocumentReference>, String> {
    let root = task_directory(workspace, task_id)?.join("documents");
    documents
        .into_iter()
        .map(|document| {
            work.check()?;
            document.validate()?;
            let bytes = workspace_document(workspace, &document.path, work)?;
            let text =
                std::str::from_utf8(&bytes).map_err(|e| format!("{}: {e}", document.path))?;
            let (first_line, last_line) = section(text, document.heading.as_deref())
                .map_err(|error| format!("{}: {error}", document.path))?;
            let sha256 = sha256(&bytes);
            publish(&root, &sha256, &bytes)?;
            Ok(DocumentReference {
                document,
                sha256,
                first_line,
                last_line,
            })
        })
        .collect()
}

fn task_directory(workspace: &Workspace, task_id: &str) -> Result<std::path::PathBuf, String> {
    if task_id.is_empty()
        || !task_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Invalid task ID for local memory.".into());
    }
    Ok(workspace.state.join(task_id).join("memory"))
}

fn workspace_document(
    workspace: &Workspace,
    path: &str,
    work: &WorkControl,
) -> Result<Vec<u8>, String> {
    let path = Path::new(path);
    files::validate_path(path)
        .map_err(|error| format!("Memory document {}: {error}", path.display()))?;
    if workspace.ignored(path, work)? {
        return Err(format!(
            "Memory document {} is Git-ignored.",
            path.display()
        ));
    }
    files::read(&workspace.root, path)
        .map(|(bytes, _)| bytes)
        .map_err(|error| format!("Read memory document {}: {error}", path.display()))
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let stripped = line.trim_start();
    if line.len() - stripped.len() > 3 {
        return None;
    }
    let (level, title) = stripped.split_once(' ')?;
    (1..=6).contains(&level.len()).then_some(())?;
    level
        .bytes()
        .all(|b| b == b'#')
        .then_some((level.len(), title.trim().trim_end_matches('#').trim_end()))
}

fn headings(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut fence = None;
    text.lines().enumerate().filter_map(move |(index, line)| {
        let line_start = line.trim_start();
        let marker = line_start.as_bytes().first().copied();
        if let Some(marker) = marker.filter(|b| matches!(b, b'~' | b'\x60')) {
            let count = line_start.bytes().take_while(|b| *b == marker).count();
            if count >= 3 {
                match fence {
                    Some((opened, length))
                        if opened == marker
                            && count >= length
                            && line_start[count..].trim().is_empty() =>
                    {
                        fence = None
                    }
                    None => fence = Some((marker, count)),
                    _ => {}
                }
                return None;
            }
        }
        fence
            .is_none()
            .then(|| heading(line))
            .flatten()
            .map(|(level, title)| (index + 1, level, title))
    })
}

fn section(text: &str, selected: Option<&str>) -> Result<(usize, usize), String> {
    let total = text.lines().count();
    if total == 0 {
        return Err("Memory document is empty.".into());
    }
    let Some(selected) = selected else {
        return Ok((1, total));
    };
    let headers: Vec<_> = headings(text).collect();
    let mut matches = headers
        .iter()
        .enumerate()
        .filter(|(_, (_, _, title))| *title == selected);
    let (position, &(first, level, _)) = matches
        .next()
        .ok_or_else(|| format!("Missing heading {selected:?}."))?;
    if matches.next().is_some() {
        return Err(format!("Ambiguous heading {selected:?}."));
    }
    let end = headers[position + 1..]
        .iter()
        .find(|(_, depth, _)| *depth <= level)
        .map_or(total, |(line, _, _)| line - 1);
    Ok((first, end))
}

fn publish(root: &Path, digest: &str, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let name = root.join(format!("{digest}.md"));
    persist_blob(root, &name, bytes).map_err(|error| format!("Publish memory document: {error}"))
}

pub(super) fn load_document(
    workspace: &Workspace,
    task_id: &str,
    reference: &DocumentReference,
    work: &WorkControl,
) -> Result<String, String> {
    work.check()?;
    let root = task_directory(workspace, task_id)?.join("documents");
    let digest = &reference.sha256;
    if !valid_digest(digest) {
        return Err("Invalid memory document digest.".into());
    }
    let path = format!("{digest}.md");
    let bytes = match files::read(&root, Path::new(&path)) {
        Ok((bytes, _)) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            workspace_document(workspace, &reference.document.path, work)?
        }
        Err(error) => {
            return Err(format!(
                "Read memory document {}: {error}",
                reference.document.path
            ));
        }
    };
    if sha256(&bytes) != *digest {
        return Err(format!(
            "Memory document {} does not match registered SHA-256 {digest}.",
            reference.document.path
        ));
    }
    if !root.join(&path).exists() {
        publish(&root, digest, &bytes)?;
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

pub(super) fn write_view(workspace: &Workspace, view: &TaskMemory<'_>) -> Result<(), String> {
    let root = task_directory(workspace, view.task_id)?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let index = serde_json::to_vec_pretty(view).map_err(|e| e.to_string())?;
    replace(&root, "index.json", &index)?;
    replace(&root, "checkpoint.md", checkpoint(view).as_bytes())
}

fn replace(root: &Path, path: &str, bytes: &[u8]) -> Result<(), String> {
    let result = (|| -> std::io::Result<()> {
        let mut handle = tempfile::NamedTempFile::new_in(root)?;
        handle.write_all(bytes)?;
        handle.as_file().sync_all()?;
        handle.persist(root.join(path))?;
        fs::File::open(root)?.sync_all()
    })();
    result.map_err(|error| format!("Write task memory {path}: {error}"))
}

fn checkpoint(view: &TaskMemory<'_>) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "# Task {}\n\nRevision {} · ledger event {} · workspace {}\n\n## Goal\n\n{}\n\n## Current work\n\n",
        view.task_id,
        view.revision,
        view.cursor,
        view.workspace
            .map_or("not confirmed", |snapshot| snapshot.fingerprint.as_str()),
        view.goal,
    );
    let _ = writeln!(
        text,
        "- Outcome: {:?}\n- Active step: {}\n- Verified steps: {}\n- Changed paths: {}\n- Pending checks: {}",
        view.outcome,
        view.active_step.unwrap_or("not selected"),
        view.finished_steps.join(", "),
        view.changed_paths.join(", "),
        view.pending_checks.join(", ")
    );
    if let Some(action) = &view.next_action {
        let _ = writeln!(text, "- Next behavior: {action}");
    }
    if let Some(failure) = &view.latest_failure {
        let _ = writeln!(text, "\n## Latest unresolved failure\n\n{failure}");
    }
    text.push_str("\n## References\n\n");
    for reference in view.documents {
        let _ = writeln!(
            text,
            "- {} · [{}](documents/{}.md), lines {}–{} · {}",
            reference.document.id,
            reference.document.title,
            reference.sha256,
            reference.first_line,
            reference.last_line,
            reference.document.summary
        );
    }
    for evidence in view.evidence.iter().rev().take(12) {
        let _ = writeln!(
            text,
            "- {} · {:?} · receipt {}",
            evidence.tool, evidence.status, evidence.execution_id
        );
        for id in &evidence.artifact_ids {
            let _ = writeln!(text, "  - [Captured artifact](../artifacts/{id})");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_ignores_code_and_reports_ambiguous_or_missing_headings() {
        let text = "# Intro\n~~~\n## Target\n~~~\n## Target\nline\n### Detail\nmore\n## Later";
        assert_eq!(section(text, Some("Target")).unwrap(), (5, 8));
        assert!(section(text, Some("Absent")).is_err());
        assert!(section("# A\n# A", Some("A")).is_err());
    }
    #[test]
    fn registered_document_survives_worktree_changes_and_cannot_escape() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let work = WorkControl::default();
        let workspace =
            Workspace::discover(&repo, Some(&temp.path().join("state")), &work).unwrap();
        let original = "# Design\n\n## Required\noriginal\n\n## Remainder\nextra\n";
        fs::write(repo.join("design.md"), original).unwrap();
        let input = DocumentInput {
            id: "design".into(),
            path: "design.md".into(),
            title: "Design".into(),
            summary: "Current requirement".into(),
            heading: Some("Required".into()),
            required: true,
            step: None,
        };
        let reference = register_documents(&workspace, "task", vec![input.clone()], &work)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!((reference.first_line, reference.last_line), (3, 5));
        let pinned = task_directory(&workspace, "task")
            .unwrap()
            .join("documents")
            .join(format!("{}.md", reference.sha256));
        fs::remove_file(&pinned).unwrap();
        assert_eq!(
            load_document(&workspace, "task", &reference, &work).unwrap(),
            original
        );
        fs::write(repo.join("design.md"), "# New design\n").unwrap();
        assert_eq!(
            load_document(&workspace, "task", &reference, &work).unwrap(),
            original
        );
        fs::remove_file(&pinned).unwrap();
        assert!(
            load_document(&workspace, "task", &reference, &work)
                .unwrap_err()
                .contains("does not match")
        );
        let escape = DocumentInput {
            path: "../outside.md".into(),
            ..input
        };
        assert!(register_documents(&workspace, "task", vec![escape], &work).is_err());
    }
}
