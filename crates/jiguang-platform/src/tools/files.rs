use std::{
    borrow::Cow,
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

use jiguang_core::ports::{FileChange, FileReadPage, ToolResult, ToolStatus, WorkControl};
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

pub(crate) fn read(root: &Path, path: &Path) -> io::Result<(Vec<u8>, u32)> {
    let (dir, name) = parent(root, path, false)?;
    read_entry(&dir, name)
}

pub(super) fn is_missing(root: &Path, path: &Path) -> bool {
    let entry = parent(root, path, false).and_then(|(dir, name)| {
        fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io_error)
    });
    matches!(entry, Err(error) if error.kind() == io::ErrorKind::NotFound)
}

/// Check an empty listing scope without following symlinks or enumerating its contents.
pub(super) fn is_directory(root: &Path, path: &Path) -> io::Result<bool> {
    Ok(workspace_entry_type(root, path)? == Some(FileType::Directory))
}

pub(super) fn is_search_scope(root: &Path, path: &Path) -> io::Result<bool> {
    Ok(matches!(
        workspace_entry_type(root, path)?,
        Some(FileType::Directory | FileType::RegularFile)
    ))
}

fn workspace_entry_type(root: &Path, path: &Path) -> io::Result<Option<FileType>> {
    let entry = parent(root, path, false).and_then(|(dir, name)| {
        fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io_error)
    });
    match entry {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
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

pub(crate) fn hash_entry(
    root: &Path,
    path: &Path,
    target: Option<&Path>,
    work: &WorkControl,
) -> io::Result<Vec<u8>> {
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
        FileType::RegularFile => hash_regular_entry(open_file(&dir, name)?, target, work),
        FileType::Symlink if target.is_some() => Err(path_error(
            "An isolated verification input cannot contain a symbolic link.",
        )),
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

fn hash_regular_entry(
    mut file: File,
    target: Option<&Path>,
    work: &WorkControl,
) -> io::Result<Vec<u8>> {
    let mode = file_mode(&file)?;
    let mut output = target.map(create_snapshot_file).transpose()?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        work.check().map_err(io::Error::other)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let chunk = &buffer[..count];
        hash.update(chunk);
        if let Some(output) = &mut output {
            output.write_all(chunk)?;
        }
    }
    if let Some(output) = &output {
        output.set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    let mut fingerprint = vec![1];
    fingerprint.extend(mode.to_le_bytes());
    fingerprint.extend_from_slice(&hash.finalize());
    Ok(fingerprint)
}

fn create_snapshot_file(target: &Path) -> io::Result<File> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    File::create_new(target)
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

fn recovery_slot(id: &str, path: &Path) -> io::Result<String> {
    staging_name(id, path.as_os_str()).map(|name| name.replace(".tmp", ".swap"))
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

#[derive(Debug, PartialEq, Eq)]
struct FileVersion {
    digest: String,
    mode: u32,
    dev: u64,
    inode: u64,
    uid: u32,
    gid: u32,
}

fn version(dir: &File, name: &OsStr) -> io::Result<Option<FileVersion>> {
    let file = match open_file(dir, name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > FILE_LIMIT {
        return Err(path_error("Text file exceeds the 1 MiB tool limit."));
    }
    Ok(Some(FileVersion {
        digest: sha256(&bytes),
        mode: metadata.mode() & 0o7777,
        dev: metadata.dev(),
        inode: metadata.ino(),
        uid: metadata.uid(),
        gid: metadata.gid(),
    }))
}

fn recovery_dir(path: &Path, create: bool) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = path
        .parent()
        .ok_or_else(|| path_error("Missing Git directory."))?;
    let name = path
        .file_name()
        .ok_or_else(|| path_error("Missing recovery directory."))?;
    let metadata = File::from(fs::openat(CWD, parent, flags, Mode::empty()).map_err(io_error)?);
    if create {
        match fs::mkdirat(&metadata, name, Mode::from_raw_mode(0o700)) {
            Ok(()) => metadata.sync_all()?,
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    let dir = File::from(fs::openat(&metadata, name, flags, Mode::empty()).map_err(io_error)?);
    if file_mode(&dir)? & 0o077 != 0 {
        return Err(path_error("The Git recovery directory must be private."));
    }
    Ok(dir)
}

fn replacement_supported(target: &File, recovery: &File) -> io::Result<()> {
    if target.metadata()?.dev() != recovery.metadata()?.dev() {
        return Err(path_error(
            "Atomic replacement requires the Git directory and target on the same filesystem.",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // fstatfs initializes the struct on success.
        let fs = unsafe {
            if libc::fstatfs(target.as_raw_fd(), stat.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            stat.assume_init()
        };
        if !fs
            .f_fstypename
            .iter()
            .map(|&c| c as u8)
            .take(5)
            .eq(*b"apfs\0")
        {
            return Err(path_error("Safe replacement on macOS requires local APFS."));
        }
    }
    Ok(())
}

fn stage(dir: &File, name: &str, contents: &[u8], mode: u32) -> io::Result<File> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file =
        File::from(fs::openat(dir, name, flags, Mode::RUSR | Mode::WUSR).map_err(io_error)?);
    let result = (|| {
        file.write_all(contents)?;
        fs::fchmod(&file, Mode::from_raw_mode(mode as _)).map_err(io_error)?;
        file.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::unlinkat(dir, name, AtFlags::empty());
    }
    result.map(|()| file)
}

pub(super) fn write(
    root: &Path,
    recovery: &Path,
    change: &FileChange,
    contents: &[u8],
    id: &str,
) -> Result<Option<PathBuf>, ToolResult> {
    write_before_publish(root, recovery, change, contents, id, || {})
}

fn write_before_publish(
    root: &Path,
    recovery: &Path,
    change: &FileChange,
    contents: &[u8],
    id: &str,
    before_publish: impl FnOnce(),
) -> Result<Option<PathBuf>, ToolResult> {
    let path = Path::new(&change.path);
    let (target, name) =
        parent(root, path, change.before.is_none()).map_err(|e| conflict(path, e))?;
    let observed = version(&target, name).map_err(|e| conflict(path, e))?;
    if observed.as_ref().map(|v| &v.digest) != change.before.as_ref() {
        return Err(conflict(
            path,
            "file no longer matches the recorded precondition",
        ));
    }
    let Some(original) = observed else {
        let temp = staging_name(id, name).map_err(|e| tool_io(path, e))?;
        stage(&target, &temp, contents, 0o644).map_err(|e| tool_io(path, e))?;
        before_publish();
        let result = fs::linkat(&target, temp.as_str(), &target, name, AtFlags::empty());
        let _ = fs::unlinkat(&target, temp.as_str(), AtFlags::empty());
        if let Err(failure) = result {
            if failure == rustix::io::Errno::EXIST {
                let observed = version(&target, name).ok().flatten();
                let evidence =
                    observed.map_or_else(String::new, |v| format!(" SHA-256 {}.", v.digest));
                return Err(conflict(
                    path,
                    format!("another process created this path; its entry was retained.{evidence}"),
                ));
            }
            return Err(conflict(path, failure));
        }
        target.sync_all().map_err(|e| {
            uncertain(
                path,
                format!("new file published but directory sync failed: {e}"),
            )
        })?;
        return Ok(None);
    };
    if original.digest == change.after {
        return Ok(None);
    }
    if original.mode & 0o7000 != 0 {
        return Err(conflict(
            path,
            "safe replacement does not support special POSIX permission bits",
        ));
    }

    let backup_dir = recovery_dir(recovery, true).map_err(|e| tool_io(path, e))?;
    replacement_supported(&target, &backup_dir).map_err(|e| tool_io(path, e))?;
    let slot = recovery_slot(id, path).map_err(|e| tool_io(path, e))?;
    let backup = recovery.join(&slot);
    let staged =
        stage(&backup_dir, &slot, contents, original.mode).map_err(|e| tool_io(path, e))?;
    let check = (|| {
        let staged = staged.metadata().map_err(|e| tool_io(path, e))?;
        if staged.uid() != original.uid || staged.gid() != original.gid {
            return Err(conflict(path, "replacement would change file ownership"));
        }
        backup_dir.sync_all().map_err(|e| tool_io(path, e))?;
        if version(&target, name)
            .map_err(|e| conflict(path, e))?
            .as_ref()
            != Some(&original)
        {
            return Err(conflict(
                path,
                "file changed while the replacement was prepared",
            ));
        }
        Ok((staged.dev(), staged.ino()))
    })();
    let staged_id = match check {
        Ok(id) => id,
        Err(error) => {
            let _ = fs::unlinkat(&backup_dir, slot.as_str(), AtFlags::empty());
            return Err(error);
        }
    };

    before_publish();
    if let Err(error) = fs::renameat_with(
        &backup_dir,
        slot.as_str(),
        &target,
        name,
        fs::RenameFlags::EXCHANGE,
    ) {
        let message = format!(
            "atomic exchange failed: {error}. Recovery slot retained at {}",
            backup.display()
        );
        return Err(match error {
            rustix::io::Errno::INVAL
            | rustix::io::Errno::OPNOTSUPP
            | rustix::io::Errno::NOSYS
            | rustix::io::Errno::XDEV
            | rustix::io::Errno::NOENT => conflict(path, message),
            _ => uncertain(path, message),
        });
    }

    target
        .sync_all()
        .and_then(|_| backup_dir.sync_all())
        .map_err(|e| {
            uncertain(
                path,
                format!(
                    "directory sync failed after exchange: {e}. Inspect {}",
                    backup.display()
                ),
            )
        })?;
    let displaced = version(&backup_dir, OsStr::new(&slot));
    let published = version(&target, name);
    if !matches!(published, Ok(Some(ref v)) if (v.dev, v.inode) == staged_id
        && v.digest == change.after && v.mode == original.mode && v.uid == original.uid && v.gid == original.gid)
        || !matches!(displaced, Ok(Some(_)))
    {
        return Err(uncertain(
            path,
            format!(
                "could not confirm both entries after exchange. Inspect {}",
                backup.display()
            ),
        ));
    }
    if let Ok(Some(displaced)) = displaced
        && displaced != original
    {
        return Err(conflict(
            path,
            format!(
                "concurrent replacement detected. Displaced SHA-256 {}. Inspect the current file and the displaced entry at {}",
                displaced.digest,
                backup.display()
            ),
        ));
    }
    Ok(Some(backup))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Recovery {
    Before,
    After,
    Uncertain,
}

pub(super) fn reconcile(
    root: &Path,
    recovery: &Path,
    change: &FileChange,
    id: &str,
) -> (Recovery, Option<PathBuf>) {
    let path = Path::new(&change.path);
    if !change.preserve_displaced {
        let observed = discard_staging(root, path, id).and_then(|()| current(root, path));
        let state = match observed {
            Ok(value) if value.as_deref() == Some(&change.after) => Recovery::After,
            Ok(value) if value == change.before => Recovery::Before,
            _ => Recovery::Uncertain,
        };
        return (state, None);
    }
    let Ok((target, name)) = parent(root, path, false) else {
        return (Recovery::Uncertain, Some(recovery.to_owned()));
    };
    let Ok(slot) = recovery_slot(id, path) else {
        return (Recovery::Uncertain, Some(recovery.to_owned()));
    };
    let backup = recovery.join(&slot);
    let displaced = match recovery_dir(recovery, false) {
        Ok(dir) => version(&dir, OsStr::new(&slot)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let observed = version(&target, name);
    match (observed, displaced) {
        (Ok(Some(current)), Ok(None)) if Some(&current.digest) == change.before.as_ref() => (
            if current.digest == change.after {
                Recovery::After
            } else {
                Recovery::Before
            },
            None,
        ),
        (Ok(Some(current)), Ok(Some(old)))
            if current.mode == old.mode && current.uid == old.uid && current.gid == old.gid =>
        {
            let state = if current.digest == change.after
                && Some(&old.digest) == change.before.as_ref()
            {
                Recovery::After
            } else if Some(&current.digest) == change.before.as_ref() && old.digest == change.after
            {
                Recovery::Before
            } else {
                Recovery::Uncertain
            };
            (state, Some(backup))
        }
        (_, Ok(None)) => (Recovery::Uncertain, None),
        _ => (Recovery::Uncertain, Some(backup)),
    }
}

fn uncertain(path: &Path, message: impl std::fmt::Display) -> ToolResult {
    ToolResult::new(
        ToolStatus::Uncertain,
        format!("{}: {message}", path.display()),
    )
}

pub(super) fn conflict(path: &Path, error: impl std::fmt::Display) -> ToolResult {
    ToolResult::new(ToolStatus::Conflict, format!("{}: {error}", path.display()))
}

pub(super) fn tool_io(path: &Path, error: impl std::fmt::Display) -> ToolResult {
    ToolResult::new(ToolStatus::Error, format!("{}: {error}", path.display()))
}

pub(super) struct NumberedLines {
    pub text: String,
    start: usize,
    after_range: Option<usize>,
}

impl NumberedLines {
    pub(super) fn artifact_preview(&self, limit: usize) -> (Cow<'_, str>, FileReadPage) {
        let (preview, page) = self.read_preview(limit, true);
        let page = page.unwrap_or_else(|| FileReadPage {
            first_line: self.start,
            last_complete_line: self
                .text
                .lines()
                .count()
                .checked_sub(1)
                .map(|offset| self.start + offset),
            next_start_line: None,
            oversized_line: None,
        });
        (preview, page)
    }

    pub(super) fn read_preview(
        &self,
        limit: usize,
        implicit_end: bool,
    ) -> (Cow<'_, str>, Option<FileReadPage>) {
        let after_range = self.after_range.filter(|_| implicit_end);
        if self.text.len() <= limit {
            let page = after_range.map(|next| FileReadPage {
                first_line: self.start,
                last_complete_line: Some(next - 1),
                next_start_line: Some(next),
                oversized_line: None,
            });
            return (Cow::Borrowed(&self.text), page);
        }

        if let Some(boundary) = self.text.as_bytes()[..limit]
            .iter()
            .rposition(|byte| *byte == b'\n')
        {
            let prefix = &self.text[..=boundary];
            let next = self.start + prefix.lines().count();
            return (
                Cow::Owned(format!("{prefix}\n[preview truncated]")),
                Some(FileReadPage {
                    first_line: self.start,
                    last_complete_line: Some(next - 1),
                    next_start_line: Some(next),
                    oversized_line: None,
                }),
            );
        }

        let next = self
            .text
            .split_once('\n')
            .filter(|(_, remaining)| !remaining.is_empty())
            .map(|_| self.start + 1)
            .or(after_range);
        (
            Cow::Owned(super::preview(&self.text, limit)),
            Some(FileReadPage {
                first_line: self.start,
                last_complete_line: None,
                next_start_line: next,
                oversized_line: Some(self.start),
            }),
        )
    }
}

pub(super) fn lines(
    bytes: &[u8],
    start: Option<usize>,
    end: Option<usize>,
) -> Result<NumberedLines, String> {
    let start = start.unwrap_or(1);
    let end = end.unwrap_or(start.saturating_add(199));
    if start == 0 || end < start || end.saturating_sub(start) >= jiguang_core::ports::MAX_READ_LINES
    {
        return Err("Specify a 1-based inclusive range with at most 500 lines.".into());
    }
    let text = String::from_utf8_lossy(bytes);
    let mut result = String::new();
    let mut lines = text.split_inclusive('\n').enumerate().skip(start - 1);
    for (index, line) in lines.by_ref().take(end - start + 1) {
        use std::fmt::Write;
        let _ = write!(&mut result, "{} | {line}", index + 1);
    }
    Ok(NumberedLines {
        text: result,
        start,
        after_range: lines.next().map(|(index, _)| index + 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs as std_fs, os::unix::fs::symlink};

    const ID: &str = "00000000-0000-4000-8000-000000000007";
    const OLD: &[u8] = b"original content\n";
    const NEW: &[u8] = b"agent replacement\n";
    const USER: &[u8] = b"concurrent editor save\n";

    #[test]
    fn artifact_preview_describes_bounded_coverage_and_actual_exhaustion() {
        let log = "first\nsecond\nthird";
        let bounded = lines(log.as_bytes(), Some(1), Some(2)).unwrap();
        let (text, page) = bounded.artifact_preview(1024);
        assert_eq!(text, "1 | first\n2 | second\n");
        assert_eq!(page.first_line, 1);
        assert_eq!(page.last_complete_line, Some(2));
        assert_eq!(page.next_start_line, Some(3));

        let last = lines(log.as_bytes(), Some(3), Some(500)).unwrap();
        let (text, page) = last.artifact_preview(1024);
        assert_eq!(text, "3 | third");
        assert_eq!(page.last_complete_line, Some(3));
        assert_eq!(page.next_start_line, None);

        let past_end = lines(log.as_bytes(), Some(4), None).unwrap();
        let (text, page) = past_end.artifact_preview(1024);
        assert!(text.is_empty());
        assert_eq!(page.first_line, 4);
        assert_eq!(page.last_complete_line, None);
        assert_eq!(page.next_start_line, None);
    }

    #[test]
    fn truncated_file_preview_preserves_only_complete_lines_and_identifies_the_next_line() {
        let numbered = lines("first\n甲乙丙丁戊\nthird".as_bytes(), None, Some(3)).unwrap();
        let (preview, page) = numbered.read_preview(15, false);
        let page = page.unwrap();
        assert_eq!(preview, "1 | first\n\n[preview truncated]");
        assert_eq!(page.last_complete_line, Some(1));
        assert_eq!(page.next_start_line, Some(2));

        let numbered = lines("first\n甲乙丙丁戊\nthird".as_bytes(), Some(2), Some(3)).unwrap();
        let (preview, page) = numbered.read_preview(11, false);
        let page = page.unwrap();
        assert_eq!(preview, "2 | 甲乙\n[preview truncated]");
        assert_eq!(page.oversized_line, Some(2));
        assert_eq!(page.last_complete_line, None);
        assert_eq!(page.next_start_line, Some(3));

        let numbered = lines("甲乙丙丁戊".as_bytes(), None, None).unwrap();
        let (_, page) = numbered.read_preview(11, true);
        assert_eq!(page.unwrap().next_start_line, None);
    }

    #[test]
    fn an_implicit_line_limit_reports_continuation_only_when_the_file_has_more_lines() {
        let full = "x\n".repeat(201);
        let numbered = lines(full.as_bytes(), None, None).unwrap();
        let (preview, page) = numbered.read_preview(12 * 1024, true);
        assert_eq!(preview.lines().count(), 200);
        let page = page.unwrap();
        assert_eq!(page.last_complete_line, Some(200));
        assert_eq!(page.next_start_line, Some(201));

        let numbered = lines(full.as_bytes(), None, Some(200)).unwrap();
        assert!(numbered.read_preview(12 * 1024, false).1.is_none());
        let numbered = lines(full.as_bytes(), Some(201), None).unwrap();
        let (preview, page) = numbered.read_preview(12 * 1024, true);
        assert_eq!(preview, "201 | x\n");
        assert!(page.is_none());
    }

    struct Fixture {
        _base: tempfile::TempDir,
        recovery: PathBuf,
        root: PathBuf,
        target: PathBuf,
    }

    impl Fixture {
        fn new(existing: bool) -> Self {
            let base = tempfile::tempdir().unwrap();
            let root = base.path().join("worktree");
            let git = root.join(".git");
            std_fs::create_dir_all(&git).unwrap();
            let recovery = git.join("jiguang-recovery");
            let target = root.join("file.txt");
            if existing {
                std_fs::write(&target, OLD).unwrap();
                std_fs::set_permissions(&target, std_fs::Permissions::from_mode(0o751)).unwrap();
            }
            Self {
                _base: base,
                recovery,
                root,
                target,
            }
        }

        fn change(&self, existing: bool) -> FileChange {
            FileChange {
                path: "file.txt".into(),
                before: existing.then(|| sha256(OLD)),
                after: sha256(NEW),
                preserve_displaced: existing,
            }
        }

        fn backup(&self) -> PathBuf {
            self.recovery
                .join(recovery_slot(ID, Path::new("file.txt")).unwrap())
        }
    }

    #[test]
    fn captured_snapshot_copies_the_hashed_bytes_and_mode() {
        let fixture = Fixture::new(true);
        let work = WorkControl::default();
        let path = Path::new("file.txt");
        let target = fixture._base.path().join("snapshot/file.txt");
        let captured = hash_entry(&fixture.root, path, Some(&target), &work).unwrap();
        assert_eq!(
            captured,
            hash_entry(&fixture.root, path, None, &work).unwrap()
        );
        assert_eq!(std_fs::read(&target).unwrap(), OLD);
        assert_eq!(file_mode(&File::open(&target).unwrap()).unwrap(), 0o751);

        std_fs::write(&fixture.target, NEW).unwrap();
        assert_eq!(std_fs::read(&target).unwrap(), OLD);
        assert_ne!(
            captured,
            hash_entry(&fixture.root, path, None, &work).unwrap()
        );
    }

    #[test]
    fn captured_snapshot_refuses_a_link_without_changing_plain_snapshots() {
        let fixture = Fixture::new(true);
        let work = WorkControl::default();
        let link = Path::new("link.txt");
        symlink(&fixture.target, fixture.root.join(link)).unwrap();
        let target = fixture._base.path().join("snapshot/link.txt");
        assert_eq!(hash_entry(&fixture.root, link, None, &work).unwrap()[0], 2);
        let failure = hash_entry(&fixture.root, link, Some(&target), &work).unwrap_err();
        assert!(failure.to_string().contains("symbolic link"));
        assert!(!target.exists());
    }

    #[test]
    fn overwrite_keeps_mode_and_displaced_inode_available_to_late_editor() {
        let fixture = Fixture::new(true);
        let change = fixture.change(true);
        let mut editor = std_fs::OpenOptions::new()
            .write(true)
            .open(&fixture.target)
            .unwrap();
        let old_inode = editor.metadata().unwrap().ino();
        let retained = write(&fixture.root, &fixture.recovery, &change, NEW, ID)
            .unwrap()
            .unwrap();
        assert_eq!(std_fs::read(&fixture.target).unwrap(), NEW);
        assert_eq!(
            std_fs::metadata(&fixture.target).unwrap().mode() & 0o777,
            0o751
        );
        assert_eq!(std_fs::metadata(&retained).unwrap().ino(), old_inode);
        assert_eq!(std_fs::read(&retained).unwrap(), OLD);
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &change, ID),
            (Recovery::After, Some(retained.clone()))
        );
        editor.set_len(0).unwrap();
        editor.write_all(USER).unwrap();
        editor.sync_all().unwrap();
        assert_eq!(std_fs::read(&retained).unwrap(), USER);
        assert_eq!(std_fs::read(&fixture.target).unwrap(), NEW);
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &change, ID),
            (Recovery::Uncertain, Some(retained))
        );
    }

    #[test]
    fn overwrite_retains_an_editor_rename_after_the_last_check() {
        let fixture = Fixture::new(true);
        let change = fixture.change(true);
        let saved = fixture.root.join("editor.tmp");
        std_fs::write(&saved, USER).unwrap();
        let outcome =
            write_before_publish(&fixture.root, &fixture.recovery, &change, NEW, ID, || {
                std_fs::rename(saved, &fixture.target).unwrap();
            })
            .unwrap_err();
        let backup = fixture.backup();
        assert_eq!(outcome.status, ToolStatus::Conflict);
        assert!(outcome.output.contains(backup.to_str().unwrap()));
        assert!(outcome.output.contains(&sha256(USER)));
        assert_eq!(std_fs::read(&backup).unwrap(), USER);
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &change, ID),
            (Recovery::Uncertain, Some(backup.clone()))
        );
        assert_eq!(std_fs::read(&backup).unwrap(), USER);
    }

    #[test]
    fn new_file_publication_never_overwrites_a_concurrent_creator() {
        let fixture = Fixture::new(false);
        let change = fixture.change(false);
        let result =
            write_before_publish(&fixture.root, &fixture.recovery, &change, NEW, ID, || {
                std_fs::write(&fixture.target, USER).unwrap();
            })
            .unwrap_err();
        assert_eq!(result.status, ToolStatus::Conflict);
        assert!(result.output.contains("file.txt"));
        assert_eq!(std_fs::read(&fixture.target).unwrap(), USER);
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &change, ID),
            (Recovery::Uncertain, None)
        );
        assert_eq!(std_fs::read(&fixture.target).unwrap(), USER);
    }

    #[test]
    fn interruption_before_exchange_keeps_the_original_at_the_target() {
        let fixture = Fixture::new(true);
        let change = fixture.change(true);
        let slot = fixture.backup();
        let directory = recovery_dir(&fixture.recovery, true).unwrap();
        stage(
            &directory,
            slot.file_name().unwrap().to_str().unwrap(),
            NEW,
            0o751,
        )
        .unwrap();
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &change, ID),
            (Recovery::Before, Some(slot.clone()))
        );
        assert_eq!(std_fs::read(&fixture.target).unwrap(), OLD);
        assert_eq!(std_fs::read(&slot).unwrap(), NEW);
    }

    #[test]
    fn normal_creation_and_recovery_do_not_need_a_backup() {
        let fixture = Fixture::new(false);
        let change = fixture.change(false);
        assert_eq!(
            write(&fixture.root, &fixture.recovery, &change, NEW, ID).unwrap(),
            None
        );
        assert_eq!(std_fs::read(&fixture.target).unwrap(), NEW);
        assert_eq!(
            std_fs::metadata(&fixture.target).unwrap().mode() & 0o777,
            0o644
        );
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &change, ID),
            (Recovery::After, None)
        );
    }

    #[test]
    fn one_execution_keeps_distinct_slots_for_equal_basenames() {
        let fixture = Fixture::new(true);
        let first = write(
            &fixture.root,
            &fixture.recovery,
            &fixture.change(true),
            NEW,
            ID,
        )
        .unwrap()
        .unwrap();
        std_fs::create_dir(fixture.root.join("nested")).unwrap();
        std_fs::write(fixture.root.join("nested/file.txt"), OLD).unwrap();
        let second_change = FileChange {
            path: "nested/file.txt".into(),
            ..fixture.change(true)
        };
        let second = write(&fixture.root, &fixture.recovery, &second_change, NEW, ID)
            .unwrap()
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(std_fs::read(first).unwrap(), OLD);
        assert_eq!(std_fs::read(&second).unwrap(), OLD);
        assert_eq!(
            reconcile(&fixture.root, &fixture.recovery, &second_change, ID),
            (Recovery::After, Some(second))
        );
    }
}
