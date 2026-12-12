//! Target operations stay relative to held directories, including after a path is renamed.
use super::*;
use cap_std::fs::{Dir, OpenOptions};
use std::io::Write;

pub(super) fn open_root(root: &Path) -> Result<Dir> {
    Ok(Dir::open_ambient_dir(root, cap_std::ambient_authority())?)
}

pub(super) fn private_child(parent: &Dir, name: &str) -> Result<Dir> {
    let mut builder = cap_std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match parent.create_dir_with(name, &builder) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(parent.open_dir(name)?)
}

pub(super) fn read_target(directory: &Dir, path: &str) -> Result<(Option<String>, Option<u32>)> {
    match directory.metadata(path) {
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "Project configuration must be a regular file"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
        Err(error) => return Err(error).context("Cannot inspect Codex project configuration"),
    }
    let mut file = match directory.open(path) {
        Ok(file) => file.into_std(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
        Err(error) => return Err(error).context("Cannot read Codex project configuration"),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "Project configuration must be a regular file"
    );
    let mut text = String::new();
    (&mut file)
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .context("Project configuration must be readable UTF-8")?;
    ensure!(
        text.len() as u64 <= MAX_BYTES,
        "Project configuration exceeds the size limit"
    );
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = None;
    Ok((Some(text), mode))
}

pub(super) fn atomic_write(
    directory: &Dir,
    name: &str,
    bytes: &[u8],
    mode: Option<u32>,
) -> Result<()> {
    let temporary = format!(".baize-config-{}.tmp", uuid::Uuid::new_v4());
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = directory.open_with(&temporary, &options)?.into_std();
    let result = (|| -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode.unwrap_or(0o600)))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        directory.rename(&temporary, directory, name)?;
        sync_dir(directory)
    })();
    if result.is_err() {
        let _ = directory.remove_file(&temporary);
    }
    result
}

pub(super) fn sync_dir(directory: &Dir) -> Result<()> {
    #[cfg(unix)]
    directory.try_clone()?.into_std_file().sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_cleans_temporary_file_when_destination_cannot_be_replaced() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("config.toml")).unwrap();
        let directory = open_root(root.path()).unwrap();
        assert!(atomic_write(&directory, "config.toml", b"test", Some(0o600)).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
