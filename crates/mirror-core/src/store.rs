use crate::model::{hash_bytes, Chunk, Digest, Manifest, ObjectVersion, CHUNK_SIZE};
use anyhow::{bail, Result};
use async_trait::async_trait;
use sha2::{Digest as Sha2Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// Content-addressed local chunk storage abstraction.
pub trait ChunkStore: Send + Sync {
    fn contains(&self, digest: &Digest) -> bool;
    fn read(&self, digest: &Digest) -> Result<Vec<u8>>;
    fn write(&self, bytes: &[u8]) -> Result<Digest>;
}

#[derive(Debug, Clone)]
pub struct LocalStore {
    pub directory: PathBuf,
}

impl ChunkStore for LocalStore {
    fn contains(&self, digest: &Digest) -> bool {
        self.contains(digest)
    }

    fn read(&self, digest: &Digest) -> Result<Vec<u8>> {
        self.read(digest)
    }

    fn write(&self, bytes: &[u8]) -> Result<Digest> {
        self.write(bytes)
    }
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

    pub fn contains(&self, digest: &Digest) -> bool {
        digest.valid() && self.directory.join(digest.as_str()).is_file()
    }

    pub fn write(&self, bytes: &[u8]) -> Result<Digest> {
        let digest = hash_bytes(bytes);
        let destination = self.directory.join(digest.as_str());
        if !self.directory.is_dir() {
            fs::create_dir_all(&self.directory)?;
            let _ = fs::set_permissions(&self.directory, fs::Permissions::from_mode(0o700));
        }
        if destination.is_file() {
            // Verify pre-existing object so silent on-disk corruption is never reused.
            let _ = self.read(&digest)?;
            return Ok(digest);
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".object-")
            .tempfile_in(&self.directory)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let temp_path = temp.into_temp_path();
        let linked_new = match fs::hard_link(&temp_path, &destination) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e.into()),
        };
        drop(temp_path);
        if !linked_new {
            // Another writer raced us; verify the winning object's digest.
            let _ = self.read(&digest)?;
        }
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
