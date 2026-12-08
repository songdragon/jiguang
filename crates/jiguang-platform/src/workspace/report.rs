use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};

use jiguang_core::ports::WorkControl;
use tempfile::TempDir;

use super::{GIT_LIST_LIMIT, Workspace, bounded_git, git_command, git_output};
use crate::storage::artifacts::CAPTURE_LIMIT;

/// Use Git's status and diff algorithms with our own configuration and a copied index.
/// Reading attributes may select a driver by name, but this repository defines no executable drivers.
struct ReportRepository<'a> {
    workspace: &'a Workspace,
    directory: TempDir,
    objects: PathBuf,
    settings: Vec<OsString>,
    has_head: bool,
    work: &'a WorkControl,
}

impl<'a> ReportRepository<'a> {
    fn open(workspace: &'a Workspace, work: &'a WorkControl) -> Result<Self, String> {
        let directory = tempfile::tempdir_in(&workspace.state).map_err(report_io)?;
        let root = &workspace.root;
        let objects = git_path(root, "objects", work)?;
        let (format, _) = git_output(
            root,
            &["rev-parse", "--show-object-format"],
            64,
            false,
            work,
        )?;
        let format = match format.strip_suffix(b"\n").unwrap_or(&format) {
            b"sha1" => "--object-format=sha1",
            b"sha256" => "--object-format=sha256",
            _ => return Err("Unsupported Git object format for the workspace report.".into()),
        };
        git_output(
            directory.path(),
            &["init", "--quiet", "--bare", "--template=", format],
            4096,
            false,
            work,
        )?;
        fs::create_dir_all(directory.path().join("info")).map_err(report_io)?;
        let head = workspace.head(work)?;
        if let Some(head) = &head {
            fs::write(directory.path().join("HEAD"), format!("{head}\n")).map_err(report_io)?;
        }
        for path in [
            "index",
            "info/exclude",
            "info/attributes",
            "info/sparse-checkout",
        ] {
            copy_metadata(
                &git_path(root, path, work)?,
                &directory.path().join(path),
                work,
            )?;
        }
        let shared = git_path_output(
            root,
            &["rev-parse", "--path-format=absolute", "--shared-index-path"],
            work,
        )?;
        if !shared.as_os_str().is_empty() {
            let name = shared.file_name().ok_or("Invalid Git split-index path.")?;
            if !name.as_encoded_bytes().starts_with(b"sharedindex.") {
                return Err("Invalid Git split-index name.".into());
            }
            copy_metadata(&shared, &directory.path().join(name), work)?;
        }
        Ok(Self {
            workspace,
            directory,
            objects,
            settings: report_settings(root, work)?,
            has_head: head.is_some(),
            work,
        })
    }

    fn command(&self) -> Command {
        let root = &self.workspace.root;
        let mut command = git_command(root);
        command
            .env("GIT_DIR", self.directory.path())
            .env("GIT_WORK_TREE", root)
            .env("GIT_OBJECT_DIRECTORY", &self.objects)
            .args(["-c", "core.bare=false", "-c", "diff.autoRefreshIndex=false"])
            .args(&self.settings);
        command
    }

    fn output(
        &self,
        args: &[&str],
        limit: usize,
        allow_truncated: bool,
    ) -> Result<(Vec<u8>, bool), String> {
        let mut command = self.command();
        command.args(args);
        bounded_git(command, args[0], limit, allow_truncated, false, self.work)
    }
}

pub(super) fn changes(
    workspace: &Workspace,
    work: &WorkControl,
) -> Result<(Vec<u8>, bool), String> {
    let repo = ReportRepository::open(workspace, work)?;
    let (mut result, status_truncated) = repo.output(
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        CAPTURE_LIMIT,
        true,
    )?;
    result.extend_from_slice(b"\n");
    let mut args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--binary",
        "--ignore-submodules=all",
    ];
    if repo.has_head {
        args.push("HEAD");
    }
    args.push("--");
    let (diff, diff_truncated) =
        repo.output(&args, CAPTURE_LIMIT.saturating_sub(result.len()), true)?;
    result.extend_from_slice(&diff);
    let mut truncated = status_truncated || diff_truncated;
    if !repo.has_head && !truncated {
        args.insert(1, "--cached");
        let (staged, cut) = repo.output(&args, CAPTURE_LIMIT.saturating_sub(result.len()), true)?;
        result.extend_from_slice(&staged);
        truncated |= cut;
    }
    if !truncated {
        let (untracked, _) = repo.output(
            &["ls-files", "--others", "--exclude-standard", "-z"],
            GIT_LIST_LIMIT,
            false,
        )?;
        for entry in untracked
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            let mut command = repo.command();
            command
                .args([
                    "diff",
                    "--no-index",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--binary",
                    "--",
                    "/dev/null",
                ])
                .arg(OsString::from_vec(entry.to_vec()));
            let (patch, cut) = bounded_git(
                command,
                "diff",
                CAPTURE_LIMIT.saturating_sub(result.len()),
                true,
                true,
                work,
            )?;
            result.extend_from_slice(&patch);
            if cut {
                truncated = true;
                break;
            }
        }
    }
    result.truncate(CAPTURE_LIMIT);
    Ok((result, truncated))
}

fn git_path(root: &Path, name: &str, work: &WorkControl) -> Result<PathBuf, String> {
    git_path_output(
        root,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
        work,
    )
}

fn git_path_output(root: &Path, args: &[&str], work: &WorkControl) -> Result<PathBuf, String> {
    let (path, _) = git_output(root, args, GIT_LIST_LIMIT, false, work)?;
    Ok(OsString::from_vec(path.strip_suffix(b"\n").unwrap_or(&path).to_vec()).into())
}

fn copy_metadata(from: &Path, to: &Path, work: &WorkControl) -> Result<(), String> {
    let mut source = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(from)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(report_io(error)),
    };
    if !source.metadata().map_err(report_io)?.is_file() {
        return Err("Git report metadata must be a regular file.".into());
    }
    let mut destination = File::create(to).map_err(report_io)?;
    let mut buffer = [0; 64 * 1024];
    loop {
        work.check()?;
        let count = source.read(&mut buffer).map_err(report_io)?;
        if count == 0 {
            break;
        }
        destination.write_all(&buffer[..count]).map_err(report_io)?;
    }
    Ok(())
}

fn report_settings(root: &Path, work: &WorkControl) -> Result<Vec<OsString>, String> {
    // Only settings that change matching, built-in conversion, or reported file modes.
    const SETTINGS: &[&[u8]] = &[
        b"core.filemode",
        b"core.ignorecase",
        b"core.symlinks",
        b"core.autocrlf",
        b"core.eol",
        b"core.attributesfile",
        b"core.excludesfile",
        b"core.sparsecheckout",
        b"core.sparsecheckoutcone",
    ];
    let mut command = git_command(root);
    command.args(["config", "--null", "--get-regexp", "^core\\."]);
    let (config, _) = bounded_git(
        command,
        "report configuration",
        1024 * 1024,
        false,
        true,
        work,
    )?;
    let mut result = Vec::new();
    for record in config
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let (key, value) = record
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or((record, b"true".as_slice()), |newline| {
                (&record[..newline], &record[newline + 1..])
            });
        if SETTINGS.contains(&key) {
            let mut entry = key.to_vec();
            entry.push(b'=');
            entry.extend_from_slice(value);
            result.push(OsString::from("-c"));
            result.push(OsString::from_vec(entry));
        }
    }
    Ok(result)
}

fn report_io(error: io::Error) -> String {
    format!("Git report metadata: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let work = WorkControl::default();
        assert!(
            git_output(root, args, GIT_LIST_LIMIT, false, &work).is_ok(),
            "{args:?}"
        );
    }

    fn commit(root: &Path) {
        git(root, &["add", "--all"]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "Baseline",
            ],
        );
    }

    fn report(root: &Path, state: &Path) -> String {
        let work = WorkControl::default();
        let workspace = Workspace::discover(root, Some(state), &work).unwrap();
        workspace.scan_snapshot(None, &work).unwrap();
        let (bytes, truncated) = changes(&workspace, &work).unwrap();
        assert!(!truncated);
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn report_uses_file_data_without_installing_configured_drivers() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "--template="]);
        fs::write(root.join("file.txt"), "original\n").unwrap();
        fs::write(
            root.join(".gitattributes"),
            "*.txt filter=fixture diff=fixture\n",
        )
        .unwrap();
        commit(&root);
        for (key, value) in [
            ("filter.fixture.clean", "false"),
            ("filter.fixture.process", "false"),
            ("filter.fixture.required", "true"),
            ("diff.fixture.command", "false"),
            ("diff.fixture.textconv", "false"),
        ] {
            git(&root, &["config", key, value]);
        }
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(root.join(".git/info/exclude"), "ignored.txt\n").unwrap();
        fs::write(root.join("ignored.txt"), "ignored\n").unwrap();
        fs::write(
            root.join("file.txt"),
            "edited content has a different length\n",
        )
        .unwrap();
        let original_index = fs::read(root.join(".git/index")).unwrap();
        let report = report(&root, &temp.path().join("state"));
        assert!(report.contains(" M file.txt"), "{report}");
        assert!(
            report.contains("-original\n+edited content has a different length"),
            "{report}"
        );
        assert!(!report.contains("ignored.txt"), "{report}");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), original_index);
    }

    #[test]
    fn unborn_repo_reports_staged_unstaged_and_untracked_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "--template="]);
        fs::write(root.join("staged.txt"), "stage me\n").unwrap();
        git(&root, &["add", "staged.txt"]);
        fs::write(root.join("staged.txt"), "current longer content\n").unwrap();
        fs::write(root.join("draft.txt"), "a draft\n").unwrap();
        let report = report(&root, &temp.path().join("state"));
        for expected in [
            "AM staged.txt",
            "?? draft.txt",
            "+stage me",
            "+current longer content",
            "+a draft",
        ] {
            assert!(report.contains(expected), "{report}");
        }
    }

    #[test]
    fn report_can_read_a_linked_worktree_with_a_split_index() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "--template="]);
        fs::write(root.join("file.txt"), "original\n").unwrap();
        commit(&root);
        let linked = temp.path().join("linked");
        git(
            &root,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "linked",
                linked.to_str().unwrap(),
            ],
        );
        git(&linked, &["update-index", "--split-index"]);
        fs::write(linked.join("file.txt"), "linked worktree update\n").unwrap();
        let report = report(&linked, &temp.path().join("state"));
        assert!(report.contains(" M file.txt"), "{report}");
        assert!(report.contains("+linked worktree update"), "{report}");
        assert!(!report.contains("?? .git"), "{report}");
    }
}
