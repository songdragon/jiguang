use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

use jiguang_core::model::ReplayRef;
use serde::{Serialize, de::DeserializeOwned};

use super::artifacts::{persist_blob, sha256};

const MAX_ASSISTANT_BYTES: usize = 1024 * 1024;

/// Owned by the adapter. These blobs are deliberately absent from the workspace artifact store.
#[derive(Clone)]
pub struct PrivateReplayStore {
    root: PathBuf,
    owner: u32,
}

impl PrivateReplayStore {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        let open = || -> io::Result<Self> {
            match DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    if let Some(parent) = root.parent() {
                        File::open(parent)?.sync_all()?;
                        if let Some(state_root) = parent.parent() {
                            File::open(state_root)?.sync_all()?;
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            let dir = root.symlink_metadata()?;
            if !dir.is_dir() || dir.mode() & 0o077 != 0 {
                return Err(io::Error::other("expected a private replay directory"));
            }
            Ok(Self {
                root: root.clone(),
                owner: dir.uid(),
            })
        };
        open().map_err(|error| format!("Open private model replay: {error}"))
    }

    pub(crate) fn save<T: Serialize + ?Sized>(&self, content: &T) -> Result<ReplayRef, String> {
        let bytes =
            serde_json::to_vec(content).map_err(|_| "Could not encode assistant replay.")?;
        if bytes.len() > MAX_ASSISTANT_BYTES {
            return Err("Private model replay exceeds 1 MiB.".into());
        }
        let reference = ReplayRef(sha256(&bytes));
        persist_blob(&self.root, &self.root.join(&reference.0), &bytes)
            .map_err(|error| format!("Save private model replay: {error}"))?;
        self.read_bytes(&reference)?;
        Ok(reference)
    }

    pub(crate) fn load<T: DeserializeOwned>(&self, reference: &ReplayRef) -> Result<T, String> {
        let bytes = self.read_bytes(reference)?;
        serde_json::from_slice(&bytes).map_err(|_| "Invalid private model replay content.".into())
    }

    fn read_bytes(&self, reference: &ReplayRef) -> Result<Vec<u8>, String> {
        let id = &reference.0;
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Invalid private model replay reference.".into());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(id))
            .map_err(|error| format!("Read private model replay: {error}"))?;
        let metadata = file
            .metadata()
            .map_err(|error| format!("Inspect private model replay: {error}"))?;
        if !metadata.is_file() || metadata.mode() & 0o077 != 0 || metadata.uid() != self.owner {
            return Err("Invalid permissions for private model replay.".into());
        }
        let mut data = Vec::new();
        file.take(MAX_ASSISTANT_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|error| format!("Read private model replay: {error}"))?;
        if data.len() > MAX_ASSISTANT_BYTES || sha256(&data) != *id {
            return Err("Private model replay failed its integrity check.".into());
        }
        Ok(data)
    }
}
