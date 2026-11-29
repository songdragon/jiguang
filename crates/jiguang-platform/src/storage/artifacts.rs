use std::{fs, io::Write, path::PathBuf};

use jiguang_core::ports::Artifact;
use sha2::{Digest, Sha256};

pub const CAPTURE_LIMIT: usize = 256 * 1024;

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub struct ArtifactStore(PathBuf);

impl ArtifactStore {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(|error| format!("Artifact directory: {error}"))?;
        Ok(Self(root))
    }

    pub fn save(&self, bytes: &[u8], truncated: bool) -> Result<Artifact, String> {
        let id = sha256(bytes);
        let path = self.0.join(&id);
        if !path.exists() {
            let write = || -> std::io::Result<()> {
                let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
                file.write_all(bytes)?;
                file.as_file().sync_all()?;
                match file.persist_noclobber(&path) {
                    Ok(_) => {}
                    Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.error),
                }
                fs::File::open(&self.0)?.sync_all()
            };
            write().map_err(|error| format!("Save artifact: {error}"))?;
        }
        Ok(Artifact {
            id,
            bytes: bytes.len(),
            truncated,
        })
    }

    pub fn read(&self, id: &str) -> Result<Vec<u8>, String> {
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Invalid artifact ID.".into());
        }
        fs::read(self.0.join(id)).map_err(|error| format!("Read artifact {id}: {error}"))
    }

    pub fn path(&self, artifact: &Artifact) -> PathBuf {
        self.0.join(&artifact.id)
    }
}
