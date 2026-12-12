use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::Duration,
};

use jiguang_core::ports::{Snapshot, WorkControl};
use sha2::{Digest, Sha256};

use crate::storage::artifacts::sha256;

mod report;

const GIT_LIST_LIMIT: usize = 16 * 1024 * 1024;

/// Release explicitly even if a concurrent child has inherited the open
/// file description between fork and exec. A crash still releases the OS lock.
#[derive(Debug)]
pub struct WorktreeGuard(File);

impl Drop for WorktreeGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub state: PathBuf,
    git_dir: PathBuf,
}

impl Workspace {
    fn data_home(data_dir: Option<&Path>) -> Result<PathBuf, String> {
        if let Some(dir) = data_dir {
            return Ok(dir.to_owned());
        }
        Ok(env::var_os("XDG_DATA_HOME")
            .filter(|path| Path::new(path).is_absolute())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .ok_or("Set XDG_DATA_HOME or pass --data-dir.")?
            .join("jiguang"))
    }

    /// Probe a canonical worktree without creating private state for unrelated sessions.
    pub fn state_path(root: &Path, data_dir: Option<&Path>) -> Result<PathBuf, String> {
        Ok(Self::data_home(data_dir)?.join(sha256(
            root.canonicalize()
                .map_err(|e| e.to_string())?
                .as_os_str()
                .as_bytes(),
        )))
    }

    pub fn discover(
        from: &Path,
        data_dir: Option<&Path>,
        work: &WorkControl,
    ) -> Result<Self, String> {
        let raw_root = git_output(
            from,
            &["rev-parse", "--show-toplevel"],
            GIT_LIST_LIMIT,
            false,
            work,
        )?
        .0;
        let raw_root = raw_root.strip_suffix(b"\n").unwrap_or(&raw_root);
        let root = PathBuf::from(std::ffi::OsString::from_vec(raw_root.to_vec()))
            .canonicalize()
            .map_err(|error| format!("Git workspace: {error}"))?;

        let git_dir = git_output(
            &root,
            &["rev-parse", "--absolute-git-dir"],
            GIT_LIST_LIMIT,
            false,
            work,
        )?
        .0;
        let git_dir = PathBuf::from(std::ffi::OsString::from_vec(
            git_dir.strip_suffix(b"\n").unwrap_or(&git_dir).to_vec(),
        ))
        .canonicalize()
        .map_err(|error| format!("Git directory: {error}"))?;

        let data_dir = Self::data_home(data_dir)?;
        let absolute = std::path::absolute(data_dir).map_err(|error| error.to_string())?;
        // Resolve the closest existing ancestor before creating directories.
        let ancestor = absolute
            .ancestors()
            .find(|path| path.exists())
            .ok_or("Invalid data directory.")?;
        let destination = ancestor
            .canonicalize()
            .map_err(|error| error.to_string())?
            .join(
                absolute
                    .strip_prefix(ancestor)
                    .map_err(|error| error.to_string())?,
            );
        let mut normalized = PathBuf::new();
        for component in destination.components() {
            if component == std::path::Component::ParentDir {
                normalized.pop();
            } else {
                normalized.push(component);
            }
        }
        if normalized.starts_with(&root) {
            return Err("Task data must be outside the Git workspace.".into());
        }
        let state = normalized.join(sha256(root.as_os_str().as_bytes()));
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .recursive(true)
            .create(&state)
            .map_err(|error| format!("Task data: {error}"))?;
        let state = state.canonicalize().map_err(|error| error.to_string())?;
        if state.starts_with(&root) {
            return Err("Task data resolves inside the Git workspace.".into());
        }
        Ok(Self {
            root,
            state,
            git_dir,
        })
    }

    pub fn lock(&self) -> Result<Option<WorktreeGuard>, String> {
        // Keep this inode stable across runs. The OS releases the lock on process exit.
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.git_dir.join("jiguang.lock"))
            .map_err(|error| error.to_string())?;
        match file.try_lock() {
            Ok(()) => Ok(Some(WorktreeGuard(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.to_string()),
        }
    }

    pub fn ignored(&self, path: &Path, work: &WorkControl) -> Result<bool, String> {
        let mut command = git_command(&self.root);
        command
            .args(["check-ignore", "-q", "--"])
            .arg(Path::new(".").join(path));
        let (status, _) =
            capture_git(command, 0, work).map_err(|error| format!("Git ignore check: {error}"))?;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(format!(
                "Git could not check ignore rules for {}.",
                path.display()
            )),
        }
    }

    pub(crate) fn recovery_dir(&self) -> PathBuf {
        self.git_dir.join("jiguang-recovery")
    }

    /// The same Git-visible candidate paths used for snapshotting, including deletions.
    pub fn files(&self, work: &WorkControl) -> Result<Vec<PathBuf>, String> {
        let (bytes, _) = git_output(
            &self.root,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--cached",
            ],
            GIT_LIST_LIMIT,
            false,
            work,
        )?;
        let mut files: Vec<_> = bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())))
            .collect();
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }

    /// Read index inputs under the same no-follow, regular-file and size rules as the tools.
    pub fn project_text(&self, path: &Path) -> Result<String, String> {
        let (bytes, _) = crate::tools::files::read(&self.root, path).map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    }

    /// Read commit subjects locally, without interpreting user input as a pathspec.
    pub fn project_history(&self, path: &str, work: &WorkControl) -> Result<Vec<String>, String> {
        if self.head(work)?.is_none() {
            return Ok(Vec::new());
        }
        let (bytes, _) = git_output(
            &self.root,
            &[
                "--literal-pathspecs",
                "log",
                "--no-show-signature",
                "--no-notes",
                "--no-ext-diff",
                "-5",
                "--format=%H %as %s",
                "--",
                path,
            ],
            64 * 1024,
            false,
            work,
        )?;
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .map(|s| s.chars().take(240).collect())
            .collect())
    }

    /// Paths touched in either the index or working tree. Disable rename folding so
    /// a moved API affects both its old and new owners, even with embedded newlines.
    pub fn changed_paths(&self, work: &WorkControl) -> Result<Vec<String>, String> {
        self.changes_since(None, work).map(|(_, paths)| paths)
    }

    /// Resolve a moving ref once and use its commit id for the entire review.
    /// Include unstaged changes and untracked files even with a pinned base.
    pub fn changes_since(
        &self,
        base: Option<&str>,
        work: &WorkControl,
    ) -> Result<(Option<String>, Vec<String>), String> {
        let base = base
            .map(|name| self.resolve_commit(name, work))
            .transpose()?;
        let mut cached = vec![
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
        ];
        cached.extend(base.as_deref());
        cached.push("--");
        let mut paths = std::collections::BTreeSet::new();
        for args in [
            &[
                "diff",
                "--no-ext-diff",
                "--no-renames",
                "--name-only",
                "-z",
                "--",
            ][..],
            &cached,
            &["ls-files", "--others", "--exclude-standard", "-z", "--"],
        ] {
            let (raw, _) = git_output(&self.root, args, GIT_LIST_LIMIT, false, work)?;
            for name in raw.split(|b| *b == 0).filter(|name| !name.is_empty()) {
                paths.insert(
                    std::str::from_utf8(name)
                        .map_err(|_| "Cannot map non-UTF-8 Git path to a project behavior.")?
                        .to_owned(),
                );
            }
        }
        Ok((base, paths.into_iter().collect()))
    }

    /// Read only Git blobs, without checking out another tree or invoking textconv.
    /// Keep the index side even if an unstaged edit undoes a staged change.
    pub fn project_versions(
        &self,
        base: Option<&str>,
        path: &str,
        work: &WorkControl,
    ) -> Result<(Option<String>, Option<String>), String> {
        let path = Path::new(path);
        if path.is_absolute()
            || path
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err("Expected a relative Git path.".into());
        }
        let path = path.to_str().ok_or("Expected UTF-8")?;
        let oid = |args: &[&str], index: bool| -> Result<Option<String>, String> {
            let (bytes, _) = git_output(&self.root, args, 4096, false, work)?;
            let header = bytes.split(|b| *b == b'\t').next().unwrap_or_default();
            let fields = std::str::from_utf8(header)
                .map_err(|e| e.to_string())?
                .split_whitespace()
                .collect::<Vec<_>>();
            if index && !bytes.is_empty() && fields.get(2) != Some(&"0") {
                return Err("Unmerged Git index".into());
            }
            Ok(fields
                .get(if index { 1 } else { 2 })
                .filter(|_| matches!(fields.first(), Some(&"100644" | &"100755")))
                .map(|s| s.to_string()))
        };
        let blob = |id: &str| -> Result<String, String> {
            let (bytes, _) = git_output(
                &self.root,
                &["cat-file", "blob", id],
                1024 * 1024,
                false,
                work,
            )?;
            String::from_utf8(bytes).map_err(|e| e.to_string())
        };
        let before = match base {
            Some(id)
                if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                oid(
                    &["--literal-pathspecs", "ls-tree", "-z", id, "--", path],
                    false,
                )?
            }
            Some(_) => return Err("Expected a pinned commit ID".into()),
            None => None,
        };
        let staged = oid(
            &[
                "--literal-pathspecs",
                "ls-files",
                "--stage",
                "-z",
                "--",
                path,
            ],
            true,
        )?;
        let old = before.as_deref().map(blob).transpose()?;
        let index = if staged == before {
            old.clone()
        } else {
            staged.as_deref().map(blob).transpose()?
        };
        Ok((old, index))
    }

    fn resolve_commit(&self, name: &str, work: &WorkControl) -> Result<String, String> {
        if name.trim().is_empty() || name.starts_with('-') {
            return Err("Expected a Git base commit.".into());
        }
        let reference = format!("{name}^{{commit}}");
        let (raw, _) = git_output(
            &self.root,
            &["rev-parse", "--verify", "--end-of-options", &reference],
            128,
            false,
            work,
        )
        .map_err(|error| format!("Cannot resolve --base to a commit: {error}"))?;
        let id = std::str::from_utf8(&raw).map_err(|e| e.to_string())?.trim();
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Git did not return a single commit id.".into());
        }
        Ok(id.to_owned())
    }

    pub async fn snapshot(&self, work: &WorkControl) -> Result<Snapshot, String> {
        let workspace = self.clone();
        let work = work.clone();
        tokio::task::spawn_blocking(move || workspace.scan_snapshot(None, &work))
            .await
            .map_err(|error| format!("Workspace snapshot worker: {error}"))?
    }

    pub(crate) fn scan_snapshot(
        &self,
        destination: Option<&Path>,
        work: &WorkControl,
    ) -> Result<Snapshot, String> {
        let head = self.head(work)?;
        let mut hash = Sha256::new();
        hash_field(&mut hash, head.as_deref().unwrap_or("").as_bytes());
        let (index, _) = git_output(
            &self.root,
            &["ls-files", "--stage", "-z"],
            GIT_LIST_LIMIT,
            false,
            work,
        )?;
        hash_field(&mut hash, &index);
        for path in self.files(work)? {
            work.check()?;
            hash_field(&mut hash, path.as_os_str().as_bytes());
            let root = &self.root;
            let target = destination.map(|directory| directory.join(&path));
            let captured = crate::tools::files::hash_entry(root, &path, target.as_deref(), work)
                .map_err(|error| format!("Fingerprint {}: {error}", path.display()))?;
            hash_field(&mut hash, &captured);
        }
        work.check()?;
        Ok(Snapshot {
            head,
            fingerprint: format!("{:x}", hash.finalize()),
        })
    }

    fn head(&self, work: &WorkControl) -> Result<Option<String>, String> {
        let mut command = git_command(&self.root);
        command.args(["rev-parse", "--verify", "--quiet", "HEAD"]);
        let (status, output) =
            capture_git(command, 256, work).map_err(|error| format!("Git HEAD: {error}"))?;
        match status.code() {
            Some(0) if output.len() <= 256 => {
                Ok(Some(String::from_utf8_lossy(&output).trim().to_owned()))
            }
            Some(1) => Ok(None),
            _ => Err("Unable to read Git HEAD.".into()),
        }
    }

    pub async fn changes(&self, work: &WorkControl) -> Result<(Vec<u8>, bool), String> {
        let workspace = self.clone();
        let work = work.clone();
        tokio::task::spawn_blocking(move || report::changes(&workspace, &work))
            .await
            .map_err(|error| format!("Workspace diff worker: {error}"))?
    }
}

pub fn command_environment(command: &mut Command) {
    command.env_clear();
    for name in [
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
        "USER",
        "LOGNAME",
        "TERM",
        "SYSTEMROOT",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
}

fn git_command(root: &Path) -> Command {
    let mut command = Command::new(internal_git());
    command_environment(&mut command);
    command
        .args([
            "--no-pager",
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .current_dir(root)
        .stdin(Stdio::null())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn internal_git() -> PathBuf {
    const SYSTEM_GIT: &[&str] = &[
        "/usr/bin/git",
        "/bin/git",
        "/opt/homebrew/bin/git",
        "/usr/local/bin/git",
    ];
    if let Some(path) = SYSTEM_GIT.iter().map(Path::new).find(|path| path.is_file()) {
        return path.into();
    }
    if let Some(paths) = env::var_os("PATH") {
        // Fallback for installations outside system paths. Ignore relative entries and
        // executables supplied by a checkout, including symlinks that point into one.
        let in_checkout = |path: &Path| {
            path.ancestors()
                .any(|ancestor| ancestor.join(".git").exists())
        };
        for directory in env::split_paths(&paths).filter(|path| path.is_absolute()) {
            if let Ok(executable) = directory.join("git").canonicalize()
                && executable.is_file()
                && !in_checkout(&directory)
                && !in_checkout(&executable)
            {
                return executable;
            }
        }
    }
    SYSTEM_GIT[0].into()
}

fn git_output(
    root: &Path,
    args: &[&str],
    limit: usize,
    allow_truncated: bool,
    work: &WorkControl,
) -> Result<(Vec<u8>, bool), String> {
    let mut command = git_command(root);
    command.args(args);
    bounded_git(command, args[0], limit, allow_truncated, false, work)
}

fn bounded_git(
    command: Command,
    operation: &str,
    limit: usize,
    allow_truncated: bool,
    accept_difference: bool,
    work: &WorkControl,
) -> Result<(Vec<u8>, bool), String> {
    let (status, mut bytes) =
        capture_git(command, limit, work).map_err(|error| format!("Git {operation}: {error}"))?;
    let truncated = bytes.len() > limit;
    if truncated && allow_truncated {
        bytes.truncate(limit);
        return Ok((bytes, true));
    }
    if !(status.success() || accept_difference && status.code() == Some(1)) || truncated {
        return Err(format!(
            "Git {operation} failed or its output exceeded {limit} bytes ({status})."
        ));
    }
    Ok((bytes, false))
}

fn capture_git(
    mut command: Command,
    limit: usize,
    work: &WorkControl,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    const POLL_MS: i32 = 20;
    work.check().map_err(io::Error::other)?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut pipe = child.stdout.take().expect("piped");
    let mut bytes = Vec::new();
    let mut descriptor = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut buffer = [0; 8192];
    let capture = (|| {
        loop {
            work.check().map_err(io::Error::other)?;
            // This process owns the sole reader. Read after poll reports data or EOF.
            let ready = unsafe { libc::poll(&mut descriptor, 1, POLL_MS) };
            if ready == 0 {
                continue;
            }
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            let capacity = buffer.len().min(limit + 1 - bytes.len());
            let length = pipe.read(&mut buffer[..capacity])?;
            bytes.extend_from_slice(&buffer[..length]);
            if bytes.len() > limit {
                return Ok(None);
            }
            if length == 0 {
                break;
            }
        }
        loop {
            work.check().map_err(io::Error::other)?;
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status));
            }
            thread::sleep(Duration::from_millis(2));
        }
    })();
    match capture {
        Ok(Some(status)) => Ok((status, bytes)),
        Ok(None) => stop_git(child).map(|status| (status, bytes)),
        Err(error) => {
            stop_git(child)?;
            Err(error)
        }
    }
}

fn stop_git(mut child: Child) -> io::Result<ExitStatus> {
    let _ = child.kill();
    child.wait()
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub(crate) fn file_mode(file: &File) -> io::Result<u32> {
    Ok(file.metadata()?.permissions().mode() & 0o777)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    #[test]
    fn guard_releases_the_lock_even_while_a_duplicate_descriptor_is_alive() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace {
            root: dir.path().into(),
            state: dir.path().into(),
            git_dir: dir.path().into(),
        };
        let guard = ws.lock().unwrap().unwrap();
        let duplicate = guard.0.try_clone().unwrap();
        assert!(ws.lock().unwrap().is_none());
        drop(guard);
        let next = ws.lock().unwrap().unwrap();
        drop(duplicate);
        assert!(ws.lock().unwrap().is_none());
        drop(next);
        assert!(ws.lock().unwrap().is_some());
    }

    #[test]
    fn stopped_git_capture_reaps_a_silent_process() {
        let directory = tempfile::tempdir().unwrap();
        for close_stdout in [false, true] {
            let marker = directory
                .path()
                .join(if close_stdout { "closed" } else { "open" });
            let mut command = Command::new("/bin/sh");
            command.args([
                "-c",
                r#"echo "$$" > "$1"; if [ "$2" = "true" ]; then exec 1>&-; fi; exec /bin/sleep 30"#,
                "fixture",
            ])
                .arg(&marker)
                .arg(close_stdout.to_string());
            let mut work = WorkControl::default();
            let started = Instant::now();
            let stopper = if close_stdout {
                work.deadline = Some(started + Duration::from_millis(300));
                None
            } else {
                let cancel = work.cancel.clone();
                let marker = marker.clone();
                Some(thread::spawn(move || {
                    // Redirection creates the marker before the shell writes its PID.
                    while started.elapsed() < Duration::from_secs(2) {
                        if fs::read_to_string(&marker)
                            .is_ok_and(|pid| pid.trim().parse::<libc::pid_t>().is_ok())
                        {
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    cancel.cancel();
                }))
            };
            let error = capture_git(command, 16, &work).unwrap_err();
            if let Some(stopper) = stopper {
                stopper.join().unwrap();
            }
            assert!(started.elapsed() < Duration::from_secs(3));
            let expected = if close_stdout {
                "Run time budget exhausted."
            } else {
                "Run cancelled."
            };
            assert_eq!(error.to_string(), expected);
            let pid: libc::pid_t = fs::read_to_string(marker).unwrap().trim().parse().unwrap();
            // A completed wait removes the direct child, including its zombie entry.
            assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
            eprintln!("{expected} Git child reaped in {:?}.", started.elapsed());
        }
    }
}
