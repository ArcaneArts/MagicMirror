use crate::model::{hash_bytes, Chunk, Digest, Manifest, ObjectVersion, CHUNK_SIZE};
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcReport {
    pub scanned: usize,
    pub removed: usize,
    pub bytes_reclaimed: u64,
    pub kept: usize,
}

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

    /// Safely remove unreferenced chunk files older than `min_age`.
    /// Never removes any digest in `live_digests`, temp files (`.` prefix), or fresh objects.
    pub fn gc(&self, live_digests: &HashSet<Digest>, min_age: Duration) -> Result<GcReport> {
        let mut report = GcReport::default();
        if !self.directory.is_dir() {
            return Ok(report);
        }
        let now = SystemTime::now();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let digest = Digest(name);
            if !digest.valid() {
                continue;
            }
            report.scanned += 1;
            if live_digests.contains(&digest) {
                report.kept += 1;
                continue;
            }
            let age = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .unwrap_or(Duration::ZERO);
            if age < min_age {
                report.kept += 1;
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                report.removed += 1;
                report.bytes_reclaimed += meta.len();
            } else {
                report.kept += 1;
            }
        }
        Ok(report)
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn gc_keeps_live_and_fresh_chunks_and_reclaims_aged_orphans() {
        let dir = TempDir::new().unwrap();
        let store = LocalStore::new(dir.path().join("chunks"));
        let live = store.write(b"live-chunk").unwrap();
        let orphan = store.write(b"orphan-chunk").unwrap();

        let mut keep = HashSet::new();
        keep.insert(live.clone());

        // With 1h min_age, fresh orphan is preserved.
        let r1 = store.gc(&keep, Duration::from_secs(3600)).unwrap();
        assert_eq!(r1.scanned, 2);
        assert_eq!(r1.removed, 0);
        assert_eq!(r1.kept, 2);
        assert!(store.contains(&orphan));

        // With 0s min_age, orphan is reclaimed while live chunk remains untouched.
        let r2 = store.gc(&keep, Duration::ZERO).unwrap();
        assert_eq!(r2.scanned, 2);
        assert_eq!(r2.removed, 1);
        assert_eq!(r2.bytes_reclaimed, b"orphan-chunk".len() as u64);
        assert!(store.contains(&live));
        assert!(!store.contains(&orphan));
    }
}
