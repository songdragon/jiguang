use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use jiguang_core::ports::Snapshot;
use sha2::{Digest, Sha256};

use crate::storage::artifacts::{CAPTURE_LIMIT, sha256};

const GIT_LIST_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub state: PathBuf,
    git_dir: PathBuf,
}

impl Workspace {
    pub fn discover(from: &Path, data_dir: Option<&Path>) -> Result<Self, String> {
        let raw_root = git_output(
            from,
            &["rev-parse", "--show-toplevel"],
            GIT_LIST_LIMIT,
            false,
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
        )?
        .0;
        let git_dir = PathBuf::from(std::ffi::OsString::from_vec(
            git_dir.strip_suffix(b"\n").unwrap_or(&git_dir).to_vec(),
        ))
        .canonicalize()
        .map_err(|error| format!("Git directory: {error}"))?;

        let data_dir = match data_dir {
            Some(path) => path.to_owned(),
            None => env::var_os("XDG_DATA_HOME")
                .filter(|path| Path::new(path).is_absolute())
                .map(PathBuf::from)
                .or_else(|| {
                    env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
                })
                .ok_or("Set XDG_DATA_HOME or pass --data-dir.")?
                .join("jiguang"),
        };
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

    pub fn lock(&self) -> Result<Option<File>, String> {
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
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.to_string()),
        }
    }

    pub fn ignored(&self, path: &Path) -> Result<bool, String> {
        let status = git_command(&self.root)
            .args(["check-ignore", "-q", "--"])
            .arg(Path::new(".").join(path))
            .status()
            .map_err(|error| format!("Git ignore check: {error}"))?;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(format!(
                "Git could not check ignore rules for {}.",
                path.display()
            )),
        }
    }

    pub fn files(&self) -> Result<Vec<PathBuf>, String> {
        self.list_files(true)
    }

    fn list_files(&self, include_tracked: bool) -> Result<Vec<PathBuf>, String> {
        let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
        if include_tracked {
            args.push("--cached");
        }
        let (bytes, _) = git_output(&self.root, &args, GIT_LIST_LIMIT, false)?;
        let mut files: Vec<_> = bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())))
            .collect();
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }

    pub fn snapshot(&self) -> Result<Snapshot, String> {
        let head = self.head()?;
        let mut hash = Sha256::new();
        hash_field(&mut hash, head.as_deref().unwrap_or("").as_bytes());
        let (index, _) = git_output(
            &self.root,
            &["ls-files", "--stage", "-z"],
            GIT_LIST_LIMIT,
            false,
        )?;
        hash_field(&mut hash, &index);
        for path in self.files()? {
            hash_field(&mut hash, path.as_os_str().as_bytes());
            let root = &self.root;
            let captured = crate::tools::files::hash_entry(root, &path)
                .map_err(|error| format!("Fingerprint {}: {error}", path.display()))?;
            hash_field(&mut hash, &captured);
        }
        Ok(Snapshot {
            head,
            fingerprint: format!("{:x}", hash.finalize()),
        })
    }

    fn head(&self) -> Result<Option<String>, String> {
        let output = git_command(&self.root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .output()
            .map_err(|error| format!("Git HEAD: {error}"))?;
        match output.status.code() {
            Some(0) => Ok(Some(
                String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            )),
            Some(1) => Ok(None),
            _ => Err("Unable to read Git HEAD.".into()),
        }
    }

    pub fn changes(&self) -> Result<(Vec<u8>, bool), String> {
        let (mut result, status_truncated) = git_output(
            &self.root,
            &["status", "--short", "--untracked-files=all"],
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
        ];
        if self.head()?.is_some() {
            args.extend(["HEAD", "--"]);
        } else {
            args.push("--");
        }
        let (diff, diff_truncated) = git_output(
            &self.root,
            &args,
            CAPTURE_LIMIT.saturating_sub(result.len()),
            true,
        )?;
        result.extend_from_slice(&diff);
        let mut truncated = status_truncated || diff_truncated;
        // Include staged additions on unborn branches.
        if self.head()?.is_none() && !truncated {
            args.insert(1, "--cached");
            let (staged, cut) = git_output(
                &self.root,
                &args,
                CAPTURE_LIMIT.saturating_sub(result.len()),
                true,
            )?;
            result.extend_from_slice(&staged);
            truncated |= cut;
        }
        if !truncated {
            for path in self.list_files(false)? {
                let mut command = git_command(&self.root);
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
                    .arg(path);
                let (patch, cut) = bounded_git(
                    command,
                    "diff",
                    CAPTURE_LIMIT.saturating_sub(result.len()),
                    true,
                    true,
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
    let mut command = Command::new("git");
    command_environment(&mut command);
    command
        .args([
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
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn git_output(
    root: &Path,
    args: &[&str],
    limit: usize,
    allow_truncated: bool,
) -> Result<(Vec<u8>, bool), String> {
    let mut command = git_command(root);
    command.args(args);
    bounded_git(command, args[0], limit, allow_truncated, false)
}

fn bounded_git(
    mut command: Command,
    operation: &str,
    limit: usize,
    allow_truncated: bool,
    accept_difference: bool,
) -> Result<(Vec<u8>, bool), String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("Git {operation}: {error}"))?;
    let mut bytes = Vec::new();
    let pipe = child.stdout.take().expect("piped");
    let read = pipe.take(limit as u64 + 1).read_to_end(&mut bytes);
    let truncated = bytes.len() > limit;
    if read.is_err() || truncated {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|error| format!("Git {operation}: {error}"))?;
    read.map_err(|error| format!("Git {operation}: {error}"))?;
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

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub(crate) fn file_mode(file: &File) -> io::Result<u32> {
    Ok(file.metadata()?.permissions().mode() & 0o777)
}
