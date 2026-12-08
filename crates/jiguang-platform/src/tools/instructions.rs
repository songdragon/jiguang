//! Assemble the root project instructions and the local Markdown files it explicitly imports.

use std::{collections::HashSet, io::ErrorKind, path::Path};

use jiguang_core::{context::IMPORTED_PROJECT_INSTRUCTIONS, ports::WorkControl};

use super::files;
use crate::workspace::Workspace;

const ROOT: &str = "AGENTS.md";
const INCLUDE: &str = "<!-- jiguang:include ";

pub(super) fn load(workspace: &Workspace, work: &WorkControl) -> Result<Option<String>, String> {
    let root = Path::new(ROOT);
    if workspace.ignored(root, work)? {
        return Ok(None);
    }
    let bytes = match files::read(&workspace.root, root) {
        Ok((bytes, _)) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Read {ROOT}: {error}")),
    };
    let mut text = String::from_utf8(bytes).map_err(|_| format!("{ROOT} must be UTF-8."))?;
    let imports = render_imports(workspace, &text, work)?;
    text.push_str(&imports);
    Ok(Some(text))
}

fn declared_paths(text: &str) -> Result<Vec<&Path>, String> {
    let mut seen = HashSet::from([Path::new(ROOT)]);
    let mut paths = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(import) = line.strip_prefix(INCLUDE) else {
            break;
        };
        let error = || {
            format!(
                "Invalid project instruction import in {ROOT}:{}.",
                index + 1
            )
        };
        let raw = import.strip_suffix("-->").ok_or_else(error)?.trim();
        let path = Path::new(raw);
        files::validate_path(path).map_err(|_| error())?;
        if raw.contains("://") || path.extension().is_none_or(|ext| ext != "md") {
            return Err(error());
        }
        if seen.insert(path) {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn render_imports(workspace: &Workspace, root: &str, work: &WorkControl) -> Result<String, String> {
    let paths = declared_paths(root)?;
    if paths.is_empty() {
        return Ok(String::new());
    }
    let mut rendered = IMPORTED_PROJECT_INSTRUCTIONS.to_owned();
    for path in paths {
        if workspace.ignored(path, work)? {
            return Err(format!(
                "Project instruction import is Git-ignored: {}.",
                path.display()
            ));
        }
        let (bytes, _) = files::read(&workspace.root, path).map_err(|error| {
            format!(
                "Read project instruction import {}: {error}",
                path.display()
            )
        })?;
        let body = String::from_utf8(bytes).map_err(|_| {
            format!(
                "Project instruction import {} must be UTF-8.",
                path.display()
            )
        })?;
        let heading = format!("\nProject instruction source: {}\n", path.display());
        if root.len() + rendered.len() + heading.len() + body.len() > files::FILE_LIMIT {
            return Err(format!(
                "Project instructions exceed the 1 MiB text limit while importing {}.",
                path.display()
            ));
        }
        rendered.push_str(&heading);
        rendered.push_str(&body);
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, process::Command};

    #[test]
    fn reads_only_unique_markdown_paths_from_the_root_preamble() {
        let source = "\n<!-- jiguang:include docs/a b.md -->\r\n\
            <!-- jiguang:include docs/a b.md -->\n\
            <!-- jiguang:include AGENTS.md -->\n\
            <!-- jiguang:include docs/c.md -->\n\
            # Engineering rules\n\
            <!-- jiguang:include docs/example.md -->";
        assert_eq!(
            declared_paths(source).unwrap(),
            [Path::new("docs/a b.md"), Path::new("docs/c.md")]
        );
        for invalid in [
            "../outside.md",
            "/outside.md",
            "https://example.test/a.md",
            ".git/some.md",
            "docs/private.txt",
        ] {
            let result = declared_paths(&format!("{INCLUDE}{invalid} -->")).unwrap_err();
            assert!(result.contains("AGENTS.md:1"), "{result}");
        }
        assert!(declared_paths("<!-- jiguang:include docs/c.md").is_err());
    }

    #[test]
    fn refuses_missing_ignored_linked_and_oversize_instruction_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let work = WorkControl::default();
        let workspace =
            Workspace::discover(&root, Some(&temp.path().join("state")), &work).unwrap();
        fs::write(root.join(".gitignore"), "ignored.md\n").unwrap();
        fs::write(root.join("ignored.md"), "ignored instructions").unwrap();
        let target = temp.path().join("outside.md");
        fs::write(&target, "outside the workspace").unwrap();
        symlink(&target, root.join("linked.md")).unwrap();
        fs::write(root.join("large.md"), vec![b'x'; files::FILE_LIMIT]).unwrap();
        fs::write(root.join("invalid.md"), [0xff]).unwrap();
        for (path, message) in [
            ("ignored.md", "Git-ignored"),
            ("linked.md", "Read project instruction import linked.md"),
            ("missing.md", "Read project instruction import missing.md"),
            ("large.md", "exceed the 1 MiB"),
            ("invalid.md", "must be UTF-8"),
        ] {
            fs::write(root.join(ROOT), format!("{INCLUDE}{path} -->\n# Rules\n")).unwrap();
            let error = load(&workspace, &work).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
