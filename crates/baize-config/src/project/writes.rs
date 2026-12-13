use super::*;
use cap_std::fs::{Dir, OpenOptions};
use uuid::Uuid;

/// Failures callers can distinguish without inspecting configuration values or messages.
#[derive(Debug, thiserror::Error)]
pub enum ProjectConfigError {
    #[error("Invalid backup ID")]
    InvalidBackupId,
    #[error("Backup not found")]
    BackupNotFound,
    #[error("Invalid configuration backup")]
    InvalidBackup,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigChange {
    pub backup_id: String,
    pub status: String,
    pub verification: String,
}

#[derive(Serialize, Deserialize)]
struct Backup {
    version: u32,
    root: PathBuf,
    original: Option<String>,
    original_mode: Option<u32>,
    applied_digest: String,
}

/// Apply exactly the reviewed plan. Never writes global provider configuration.
pub fn apply(
    root: &Path,
    plan_id: &str,
    replace: &[String],
    backup_root: &Path,
) -> Result<ConfigChange> {
    let root = root.canonicalize()?;
    let directory = files::open_root(&root)?;
    let _lock = lock(&root, &directory)?;
    let prepared = prepare(&root, replace)?;
    ensure!(
        prepared.plan.plan_id == plan_id,
        "Project configuration changed; review a fresh plan"
    );
    ensure!(
        prepared.plan.conflicts.is_empty(),
        "Configuration plan is blocked; review conflicts"
    );
    ensure!(
        !prepared.plan.changes.is_empty(),
        "Configuration already matches; nothing to apply"
    );
    let id = Uuid::new_v4().to_string();
    let backup = Backup {
        version: 1,
        root: root.clone(),
        original: prepared.original.clone(),
        original_mode: prepared.original_mode,
        applied_digest: digest(prepared.desired.as_bytes()),
    };
    let path = backup_path(backup_root, &root, &id)?;
    private_dir(path.parent().context("Backup directory unavailable")?)?;
    atomic_write(&path, &serde_json::to_vec(&backup)?, Some(0o600))?;
    safe_target(&root)?;
    ensure!(
        prepare(&root, replace)?.plan.plan_id == plan_id,
        "Project configuration changed during backup; no target written"
    );
    let target = files::private_child(&directory, ".codex")?;
    ensure!(
        files::read_target(&target, "config.toml")?
            == (prepared.original.clone(), prepared.original_mode),
        "Codex configuration changed before apply"
    );
    #[cfg(test)]
    tests::before_path_mutation(&root.join(TARGET));
    files::atomic_write(
        &target,
        "config.toml",
        prepared.desired.as_bytes(),
        Some(0o600),
    )
    .with_context(|| format!("Apply failed; backup {id} is available for checked recovery"))?;
    safe_target(&root)?;
    ensure!(files::read_target(&directory, TARGET)? == (Some(prepared.desired), Some(0o600).filter(|_| cfg!(unix))), "Codex configuration directory or content changed during apply; inspect the backup before recovery");
    Ok(ConfigChange {
        backup_id: id,
        status: "applied".into(),
        verification: "configured_only_not_runtime_verified".into(),
    })
}

/// Restore only if the current target still equals the applied file (or original).
pub fn restore(root: &Path, backup_id: &str, backup_root: &Path) -> Result<ConfigChange> {
    let root = root.canonicalize()?;
    let directory = files::open_root(&root)?;
    let _lock = lock(&root, &directory)?;
    let path = backup_path(backup_root, &root, backup_id)?;
    let backup: Backup = serde_json::from_str(
        &read_with_limit(&path, MAX_BYTES * 8)?.ok_or(ProjectConfigError::BackupNotFound)?,
    )
    .map_err(|_| ProjectConfigError::InvalidBackup)?;
    ensure!(
        backup.version == 1 && backup.root == root,
        ProjectConfigError::InvalidBackup
    );
    let target = match directory.open_dir(".codex") {
        Ok(target) => Some(target),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let (current, current_mode) = match &target {
        Some(target) => files::read_target(target, "config.toml")?,
        None => (None, None),
    };
    if current == backup.original && current_mode == backup.original_mode {
        return Ok(ConfigChange {
            backup_id: backup_id.into(),
            status: "already_restored".into(),
            verification: "configured_only_not_runtime_verified".into(),
        });
    }
    ensure!(
        current
            .as_ref()
            .is_some_and(|text| digest(text.as_bytes()) == backup.applied_digest),
        "Codex configuration changed since apply; refusing to overwrite later edits"
    );
    #[cfg(unix)]
    ensure!(
        current_mode == Some(0o600),
        "Codex configuration permissions changed since apply"
    );
    let target = target.context("Codex configuration directory unavailable")?;
    #[cfg(test)]
    tests::before_path_mutation(&root.join(TARGET));
    match &backup.original {
        Some(text) => files::atomic_write(
            &target,
            "config.toml",
            text.as_bytes(),
            backup.original_mode,
        )?,
        None => {
            target.remove_file("config.toml")?;
            files::sync_dir(&target)?;
        }
    }
    safe_target(&root)?;
    ensure!(files::read_target(&directory, TARGET)? == (backup.original, backup.original_mode), "Codex configuration directory or content changed during restore; inspect it before recovery");
    Ok(ConfigChange {
        backup_id: backup_id.into(),
        status: "restored".into(),
        verification: "configured_only_not_runtime_verified".into(),
    })
}

/// Recover receipt IDs after client disconnects without returning original config values.
pub fn history(root: &Path, backup_root: &Path) -> Result<Vec<ConfigChange>> {
    let root = root.canonicalize()?;
    safe_target(&root)?;
    let parent = backup_path(backup_root, &root, &Uuid::nil().to_string())?
        .parent()
        .context("Missing backup directory")?
        .to_path_buf();
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    let (current, _) = files::read_target(&files::open_root(&root)?, TARGET)?;
    let mut result = vec![];
    for entry in entries {
        ensure!(
            result.len() < 1000,
            "Too many configuration backups to list at once"
        );
        let path = entry?.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let id = path
            .file_stem()
            .and_then(|value| value.to_str())
            .context("Invalid backup filename")?;
        let expected = backup_path(backup_root, &root, id)?;
        ensure!(
            path == expected && !fs::symlink_metadata(&path)?.file_type().is_symlink(),
            "Invalid backup file"
        );
        let backup: Backup = serde_json::from_str(
            &read_with_limit(&path, MAX_BYTES * 8)?.context("Backup disappeared")?,
        )
        .map_err(|_| ProjectConfigError::InvalidBackup)?;
        ensure!(
            backup.version == 1 && backup.root == root,
            ProjectConfigError::InvalidBackup
        );
        let status = if current == backup.original {
            "restored"
        } else if current
            .as_ref()
            .is_some_and(|text| digest(text.as_bytes()) == backup.applied_digest)
        {
            "applied"
        } else {
            "later_changes_present"
        };
        result.push(ConfigChange {
            backup_id: id.into(),
            status: status.into(),
            verification: "configured_only_not_runtime_verified".into(),
        });
    }
    result.sort_by(|a, b| a.backup_id.cmp(&b.backup_id));
    Ok(result)
}

struct ConfigGuard(fs::File);

impl Drop for ConfigGuard {
    fn drop(&mut self) {
        // A concurrent child can still have a duplicate between fork and exec.
        // End ownership with this operation, even in that interval.
        let _ = self.0.unlock();
    }
}

fn lock(root: &Path, directory: &Dir) -> Result<ConfigGuard> {
    safe_target(root)?;
    let control = files::private_child(directory, ".baize")?;
    #[cfg(test)]
    tests::before_path_mutation(&root.join(".baize/project-config.lock"));
    let file = control
        .open_with(
            "project-config.lock",
            OpenOptions::new().create(true).truncate(false).write(true),
        )?
        .into_std();
    file.try_lock()
        .map_err(|_| anyhow::anyhow!("Another project configuration change is in progress"))?;
    let guard = ConfigGuard(file);
    safe_target(root)?;
    Ok(guard)
}

fn backup_path(backup_root: &Path, root: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        Uuid::parse_str(id).is_ok() && id.len() == 36,
        ProjectConfigError::InvalidBackupId
    );
    Ok(backup_root
        .join(digest(root.to_string_lossy().as_bytes()))
        .join(format!("{id}.json")))
}

fn private_dir(path: &Path) -> Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let parent = path.parent().context("Target directory unavailable")?;
    files::atomic_write(
        &files::open_root(parent)?,
        path.file_name()
            .and_then(|name| name.to_str())
            .context("Invalid target filename")?,
        bytes,
        mode,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    #[cfg(unix)]
    fn config_lock_ends_with_the_operation_even_when_a_descriptor_is_inherited() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let directory = files::open_root(&path).unwrap();
        let guard = lock(&path, &directory).unwrap();
        // Simulate an unrelated child between fork and exec.
        let inherited = guard.0.try_clone().unwrap();
        assert!(lock(&path, &directory).is_err());
        drop(guard);
        let next = lock(&path, &directory).unwrap();
        drop(inherited);
        assert!(lock(&path, &directory).is_err());
        drop(next);
    }

    type PathMutation = (PathBuf, Box<dyn FnOnce()>);
    thread_local! { static BEFORE_MUTATION: RefCell<Option<PathMutation>> = const { RefCell::new(None) }; }

    pub(super) fn before_path_mutation(path: &Path) {
        let callback = BEFORE_MUTATION.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|(target, _)| target == path) {
                slot.take().map(|(_, callback)| callback)
            } else {
                None
            }
        });
        if let Some(callback) = callback {
            callback();
        }
    }

    #[cfg(unix)]
    fn replace_target_directory_before_mutation(root: &Path, outside: &Path) {
        let root = root.canonicalize().unwrap();
        let directory = root.join(".codex");
        let retired = root.join(".codex-retired");
        let target = root.join(TARGET);
        let outside = outside.to_path_buf();
        BEFORE_MUTATION.with(|slot| {
            *slot.borrow_mut() = Some((
                target,
                Box::new(move || {
                    fs::rename(&directory, retired).unwrap();
                    std::os::unix::fs::symlink(outside, directory).unwrap();
                }),
            ))
        });
    }

    #[cfg(unix)]
    fn race_fixture(
        original: Option<&str>,
    ) -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let backups = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".agents")).unwrap();
        fs::create_dir(root.path().join(".codex")).unwrap();
        fs::write(
            root.path().join(SOURCE),
            r#"{"mcpServers":{"fixture":{"command":"fixture-command"}}}"#,
        )
        .unwrap();
        if let Some(text) = original {
            fs::write(root.path().join(TARGET), text).unwrap();
        }
        fs::write(
            outside.path().join("config.toml"),
            "model='outside-must-stay'\n",
        )
        .unwrap();
        (root, outside, backups)
    }

    #[cfg(unix)]
    #[test]
    fn directory_swap_during_apply_cannot_overwrite_an_external_configuration() {
        let (root, outside, backups) = race_fixture(Some("model='project'\n"));
        let preview = plan(root.path(), &[]).unwrap();
        replace_target_directory_before_mutation(root.path(), outside.path());
        assert!(apply(root.path(), &preview.plan_id, &[], backups.path()).is_err());
        assert_eq!(
            fs::read_to_string(outside.path().join("config.toml")).unwrap(),
            "model='outside-must-stay'\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_swap_during_restore_cannot_overwrite_an_external_configuration() {
        let (root, outside, backups) = race_fixture(Some("model='project'\n"));
        let preview = plan(root.path(), &[]).unwrap();
        let change = apply(root.path(), &preview.plan_id, &[], backups.path()).unwrap();
        replace_target_directory_before_mutation(root.path(), outside.path());
        assert!(restore(root.path(), &change.backup_id, backups.path()).is_err());
        assert_eq!(
            fs::read_to_string(outside.path().join("config.toml")).unwrap(),
            "model='outside-must-stay'\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_swap_during_restore_cannot_delete_an_external_configuration() {
        let (root, outside, backups) = race_fixture(None);
        let preview = plan(root.path(), &[]).unwrap();
        let change = apply(root.path(), &preview.plan_id, &[], backups.path()).unwrap();
        replace_target_directory_before_mutation(root.path(), outside.path());
        assert!(restore(root.path(), &change.backup_id, backups.path()).is_err());
        assert_eq!(
            fs::read_to_string(outside.path().join("config.toml")).unwrap(),
            "model='outside-must-stay'\n"
        );
    }

    #[test]
    fn configuration_lock_is_exclusive_and_released_without_deleting_it() {
        let root = tempfile::tempdir().unwrap();
        let directory = files::open_root(root.path()).unwrap();
        let held = lock(root.path(), &directory).unwrap();
        assert!(lock(root.path(), &directory).is_err());
        drop(held);
        assert!(lock(root.path(), &directory).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn control_directory_swap_cannot_create_an_external_lock_file() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let outside_path = outside.path().to_path_buf();
        let directory = files::open_root(&path).unwrap();
        let root_for_swap = path.clone();
        BEFORE_MUTATION.with(|slot| {
            *slot.borrow_mut() = Some((
                path.join(".baize/project-config.lock"),
                Box::new(move || {
                    fs::rename(
                        root_for_swap.join(".baize"),
                        root_for_swap.join(".baize-retired"),
                    )
                    .unwrap();
                    std::os::unix::fs::symlink(outside_path, root_for_swap.join(".baize")).unwrap();
                }),
            ))
        });
        assert!(lock(&path, &directory).is_err());
        assert!(!outside.path().join("project-config.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn replacing_the_visible_directory_cannot_report_a_hidden_write_as_success() {
        for restoring in [false, true] {
            let (root, _outside, backups) = race_fixture(Some("model='project'\n"));
            let preview = plan(root.path(), &[]).unwrap();
            let backup = restoring
                .then(|| apply(root.path(), &preview.plan_id, &[], backups.path()).unwrap());
            let path = root.path().canonicalize().unwrap();
            let root_for_swap = path.clone();
            BEFORE_MUTATION.with(|slot| {
                *slot.borrow_mut() = Some((
                    path.join(TARGET),
                    Box::new(move || {
                        fs::rename(
                            root_for_swap.join(".codex"),
                            root_for_swap.join(".codex-retired"),
                        )
                        .unwrap();
                        fs::create_dir(root_for_swap.join(".codex")).unwrap();
                    }),
                ))
            });
            let result = if let Some(backup) = backup {
                restore(&path, &backup.backup_id, backups.path())
            } else {
                apply(&path, &preview.plan_id, &[], backups.path())
            };
            assert!(
                result.is_err(),
                "a changed visible directory requires inspection, not success"
            );
            assert!(!path.join(TARGET).exists());
            assert!(BEFORE_MUTATION.with(|slot| slot.borrow().is_none()));
        }
    }
}
