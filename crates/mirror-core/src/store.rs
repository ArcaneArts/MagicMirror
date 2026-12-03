use crate::model::{hash_bytes, Chunk, Digest, Manifest, ObjectVersion, CHUNK_SIZE};
use anyhow::{bail, Result};
use async_trait::async_trait;
use sha2::{Digest as Sha2Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Debug, Clone)]
pub struct LocalStore {
    pub directory: PathBuf,
}

impl LocalStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    pub fn read(&self, digest: &Digest) -> Result<Vec<u8>> {
        if !digest.valid() {
            bail!("invalid object digest");
        }
        let bytes = fs::read(self.directory.join(digest.as_str()))?;
        if &hash_bytes(&bytes) != digest {
            bail!("local object checksum mismatch");
        }
        Ok(bytes)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<Digest> {
        let digest = hash_bytes(bytes);
        let destination = self.directory.join(digest.as_str());
        fs::create_dir_all(&self.directory)?;
        let _ = fs::set_permissions(&self.directory, fs::Permissions::from_mode(0o700));
        match self.read(&digest) {
            Ok(_) => return Ok(digest),
            Err(e) => {
                if let Some(io_err) = e.downcast_ref::<io::Error>() {
                    if io_err.kind() != io::ErrorKind::NotFound {
                        return Err(e);
                    }
                } else {
                    return Err(e);
                }
            }
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".object-")
            .tempfile_in(&self.directory)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let temp_path = temp.into_temp_path();
        match fs::hard_link(&temp_path, &destination) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        drop(temp_path);
        let _ = self.read(&digest)?;
        sync_directory(&self.directory)?;
        Ok(digest)
    }

    pub fn capture<R: Read>(&self, mut input: R, mode: u32) -> Result<Manifest> {
        let mut manifest = Manifest {
            digest: Digest::default(),
            size: 0,
            mode,
            chunks: Vec::new(),
        };
        let mut full = Sha256::new();
        let mut buffer = vec![0u8; CHUNK_SIZE];
        loop {
            let mut count = 0usize;
            while count < CHUNK_SIZE {
                let n = input.read(&mut buffer[count..])?;
                if n == 0 {
                    break;
                }
                count += n;
            }
            if count > 0 {
                let slice = &buffer[..count];
                let digest = self.write(slice)?;
                full.update(slice);
                manifest.size += count as i64;
                manifest.chunks.push(Chunk {
                    digest,
                    size: count,
                });
            }
            if count < CHUNK_SIZE {
                manifest.digest = Digest(hex::encode(full.finalize()));
                return Ok(manifest);
            }
        }
    }
}

pub fn sync_directory(path: &Path) -> Result<()> {
    let dir = File::open(path)?;
    dir.sync_all()?;
    Ok(())
}

pub fn create_staging_file(staging: &Path) -> Result<NamedTempFile> {
    Ok(tempfile::Builder::new()
        .prefix(".mirror-incoming-")
        .tempfile_in(staging)?)
}

#[async_trait]
pub trait RetainedStore: Send + Sync {
    async fn put(&self, digest: &Digest, data: &[u8]) -> Result<ObjectVersion>;
    async fn read(&self, digest: &Digest, version: &ObjectVersion) -> Result<Vec<u8>>;
    async fn verify(&self, digest: &Digest, version: &ObjectVersion) -> Result<()>;
}
