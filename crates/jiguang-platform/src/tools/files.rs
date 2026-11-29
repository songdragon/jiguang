use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path},
};

use jiguang_core::ports::{FileChange, ToolResult, ToolStatus};
use rustix::fs::{self, AtFlags, CWD, FileType, Mode, OFlags};
use sha2::{Digest, Sha256};

use crate::{storage::artifacts::sha256, workspace::file_mode};

pub(super) const FILE_LIMIT: usize = 1024 * 1024;

fn io_error(error: rustix::io::Errno) -> io::Error {
    io::Error::from_raw_os_error(error.raw_os_error())
}

fn path_error(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn validate_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || !path.components().all(|part| match part {
            Component::Normal(name) => !name.as_encoded_bytes().eq_ignore_ascii_case(b".git"),
            _ => false,
        })
    {
        return Err(path_error(
            "Use a workspace-relative path without .git or parent traversal.",
        ));
    }
    Ok(())
}

fn parent<'a>(root: &Path, path: &'a Path, create: bool) -> io::Result<(File, &'a OsStr)> {
    validate_path(path)?;
    let mut dir = File::from(
        fs::openat(
            CWD,
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io_error)?,
    );
    let mut components = path.iter().peekable();
    while let Some(part) = components.next() {
        if components.peek().is_none() {
            return Ok((dir, part));
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let descend = match fs::openat(&dir, part, flags, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                match fs::mkdirat(&dir, part, Mode::from_raw_mode(0o755)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(io_error(error)),
                }
                dir.sync_all()?;
                fs::openat(&dir, part, flags, Mode::empty())
            }
            result => result,
        };
        dir = File::from(descend.map_err(io_error)?);
        match fs::statat(&dir, ".git", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {
                return Err(path_error(
                    "Nested Git workspaces are outside this tool's scope.",
                ));
            }
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Err(path_error("Missing file name."))
}

fn open_file(dir: &File, name: &OsStr) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(fs::openat(dir, name, flags, Mode::empty()).map_err(io_error)?);
    if !file.metadata()?.is_file() {
        return Err(path_error("Only regular files can be read or edited."));
    }
    Ok(file)
}

pub(super) fn read(root: &Path, path: &Path) -> io::Result<(Vec<u8>, u32)> {
    let (dir, name) = parent(root, path, false)?;
    read_entry(&dir, name)
}

fn read_entry(dir: &File, name: &OsStr) -> io::Result<(Vec<u8>, u32)> {
    let file = open_file(dir, name)?;
    let mode = file_mode(&file)?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > FILE_LIMIT {
        return Err(path_error("Text file exceeds the 1 MiB tool limit."));
    }
    Ok((bytes, mode))
}

pub(crate) fn hash_entry(root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let (dir, name) = match parent(root, path, false) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![0]),
        Err(error) => return Err(error),
    };
    let stat = match fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(value) => value,
        Err(rustix::io::Errno::NOENT) => return Ok(vec![0]),
        Err(error) => return Err(io_error(error)),
    };
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => {
            let mut file = open_file(&dir, name)?;
            let mut hash = Sha256::new();
            let mut bytes = vec![1];
            bytes.extend(file_mode(&file)?.to_le_bytes());
            io::copy(&mut file, &mut hash)?;
            bytes.extend_from_slice(&hash.finalize());
            Ok(bytes)
        }
        FileType::Symlink => {
            let mut bytes = vec![2];
            bytes.extend_from_slice(
                fs::readlinkat(&dir, name, Vec::new())
                    .map_err(io_error)?
                    .to_bytes(),
            );
            Ok(bytes)
        }
        // Gitlinks may contain arbitrary uncommitted inputs that cannot be attested here.
        FileType::Directory => Err(path_error(
            "Tracked Git submodules and directory replacements are unsupported.",
        )),
        _ => Err(path_error("Unsupported workspace file type.")),
    }
}

pub(super) fn current(root: &Path, path: &Path) -> io::Result<Option<String>> {
    match read(root, path) {
        Ok((bytes, _)) => Ok(Some(sha256(&bytes))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn staging_name(id: &str, name: &OsStr) -> io::Result<String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return Err(path_error("Invalid execution ID."));
    }
    let target = sha256(name.as_encoded_bytes());
    Ok(format!(".jiguang-{id}-{}.tmp", &target[..16]))
}

pub(super) fn discard_staging(root: &Path, path: &Path, id: &str) -> io::Result<()> {
    let (dir, name) = match parent(root, path, false) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let temp = staging_name(id, name)?;
    match fs::unlinkat(&dir, temp.as_str(), AtFlags::empty()) {
        Ok(()) => dir.sync_all(),
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(error) => Err(io_error(error)),
    }
}

pub(super) fn write(
    root: &Path,
    change: &FileChange,
    contents: &[u8],
    id: &str,
) -> Result<(), ToolResult> {
    let path = Path::new(&change.path);
    let (dir, name) =
        parent(root, path, change.before.is_none()).map_err(|error| conflict(path, error))?;

    let read_current = || match read_entry(&dir, name) {
        Ok((bytes, mode)) => Ok((Some(sha256(&bytes)), mode)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((None, 0o644)),
        Err(error) => Err(conflict(path, error)),
    };
    let (observed, mode) = read_current()?;
    if observed != change.before {
        return Err(conflict(
            path,
            "file no longer matches the recorded precondition",
        ));
    }
    if observed.as_deref() == Some(change.after.as_str()) {
        return Ok(());
    }
    let temp = staging_name(id, name).map_err(|error| tool_io(path, error))?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file = File::from(
        fs::openat(&dir, temp.as_str(), flags, Mode::RUSR | Mode::WUSR)
            .map_err(|error| tool_io(path, error))?,
    );
    let write = (|| {
        file.write_all(contents)
            .map_err(|error| tool_io(path, error))?;
        fs::fchmod(&file, Mode::from_raw_mode(mode as _)).map_err(|error| tool_io(path, error))?;
        file.sync_all().map_err(|error| tool_io(path, error))?;
        if read_current()? != (observed, mode) {
            return Err(conflict(
                path,
                "file changed while the replacement was prepared",
            ));
        }
        if change.before.is_none() {
            fs::linkat(&dir, temp.as_str(), &dir, name, AtFlags::empty())
                .map_err(|error| conflict(path, error))?;
        } else {
            fs::renameat(&dir, temp.as_str(), &dir, name).map_err(|error| conflict(path, error))?;
        }
        Ok(())
    })();
    let _ = fs::unlinkat(&dir, temp.as_str(), AtFlags::empty());
    write?;
    dir.sync_all().map_err(|error| {
        ToolResult::new(
            ToolStatus::Uncertain,
            format!(
                "{} was written but directory sync failed: {error}",
                path.display()
            ),
        )
    })
}

pub(super) fn conflict(path: &Path, error: impl std::fmt::Display) -> ToolResult {
    ToolResult::new(ToolStatus::Conflict, format!("{}: {error}", path.display()))
}

pub(super) fn tool_io(path: &Path, error: impl std::fmt::Display) -> ToolResult {
    ToolResult::new(ToolStatus::Error, format!("{}: {error}", path.display()))
}

pub(super) fn lines(
    bytes: &[u8],
    start: Option<usize>,
    end: Option<usize>,
) -> Result<String, String> {
    let start = start.unwrap_or(1);
    let end = end.unwrap_or(start.saturating_add(199));
    if start == 0 || end < start || end.saturating_sub(start) >= 500 {
        return Err("Specify a 1-based inclusive range with at most 500 lines.".into());
    }
    let text = String::from_utf8_lossy(bytes);
    let mut result = String::new();
    for (index, line) in text
        .split_inclusive('\n')
        .enumerate()
        .take(end)
        .skip(start - 1)
    {
        use std::fmt::Write;
        let _ = write!(&mut result, "{} | {line}", index + 1);
    }
    Ok(result)
}
