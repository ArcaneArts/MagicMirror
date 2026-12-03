use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

pub const CHUNK_SIZE: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Digest(pub String);

impl Digest {
    pub fn valid(&self) -> bool {
        let value = self.0.as_str();
        value.len() == 64
            && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn hash_bytes(bytes: &[u8]) -> Digest {
    let sum = Sha256::digest(bytes);
    Digest(hex::encode(sum))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub digest: Digest,
    pub size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub digest: Digest,
    pub size: i64,
    pub mode: u32,
    #[serde(default)]
    pub chunks: Vec<Chunk>,
}

impl Manifest {
    pub fn validate(&self) -> Result<()> {
        if !self.digest.valid() || self.size < 0 || self.mode > 0o777 {
            bail!("invalid manifest");
        }
        let mut remaining = self.size;
        for (index, chunk) in self.chunks.iter().enumerate() {
            if !chunk.digest.valid()
                || chunk.size == 0
                || (chunk.size as i64) > remaining
                || chunk.size > CHUNK_SIZE
                || (index + 1 < self.chunks.len() && chunk.size != CHUNK_SIZE)
            {
                bail!("invalid chunk list");
            }
            remaining -= chunk.size as i64;
        }
        if remaining != 0 || (self.size == 0 && self.digest != hash_bytes(&[])) {
            bail!("invalid file size or empty digest");
        }
        Ok(())
    }

    pub fn equal_content(&self, other: &Manifest) -> bool {
        self.digest == other.digest && self.size == other.size && self.mode == other.mode
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    pub manifest: Option<Manifest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ObjectVersion {
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub revision: String,
    pub manifest: Option<Manifest>,
    pub origin: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cloud: BTreeMap<Digest, ObjectVersion>,
    #[serde(rename = "cloudCatalog", default, skip_serializing_if = "Option::is_none")]
    pub cloud_catalog: Option<ObjectVersion>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub conflict: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl Entry {
    pub fn protected(&self) -> bool {
        let Some(manifest) = &self.manifest else {
            return false;
        };
        let Some(catalog) = &self.cloud_catalog else {
            return false;
        };
        for chunk in &manifest.chunks {
            match self.cloud.get(&chunk.digest) {
                Some(v) if !v.version.is_empty() => {}
                _ => return false,
            }
        }
        !catalog.version.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub sequence: u64,
    #[serde(default)]
    pub entries: BTreeMap<String, Entry>,
}

pub fn valid_path(value: &str) -> bool {
    if value.is_empty()
        || value == "."
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains("//")
        || value.contains(['\\', '\0', '\n', '\r'])
        || value.len() > 4096
    {
        return false;
    }
    for part in value.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.starts_with(".mirror-")
            || part.len() > 255
        {
            return false;
        }
    }
    true
}

pub fn validate_proposal(proposal: &Proposal) -> Result<()> {
    if !Digest(proposal.id.clone()).valid() || proposal.changes.is_empty() {
        bail!("invalid operation ID or empty change set");
    }
    let mut seen = HashSet::new();
    for change in &proposal.changes {
        if !valid_path(&change.path) || !seen.insert(change.path.as_str()) {
            bail!("invalid or duplicate path {:?}", change.path);
        }
        if let Some(manifest) = &change.manifest {
            manifest
                .validate()
                .map_err(|e| anyhow::anyhow!("{:?}: {}", change.path, e))?;
        }
    }
    Ok(())
}
