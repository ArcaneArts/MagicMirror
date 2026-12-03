use anyhow::{bail, Result};
use base64::Engine;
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
        value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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
#[serde(rename_all = "camelCase")]
pub struct PeerPlacement {
    pub host_id: String,
    pub verified_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub revision: String,
    pub manifest: Option<Manifest>,
    pub origin: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cloud: BTreeMap<Digest, ObjectVersion>,
    #[serde(
        rename = "cloudCatalog",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cloud_catalog: Option<ObjectVersion>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub peers: BTreeMap<String, PeerPlacement>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub conflict: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl Entry {
    /// Whether this exact revision is completely retained in the configured cloud backend.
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

    /// Count how many independent failure domains outside `requester_host` hold a verified complete copy.
    pub fn independent_copy_count(&self, requester_host: &str, cloud_external: bool) -> u32 {
        if self.manifest.is_none() {
            return 0;
        }
        let mut count = 0u32;
        if cloud_external && self.protected() {
            count += 1;
        }
        let mut peer_hosts: HashSet<&str> = HashSet::new();
        for placement in self.peers.values() {
            if !placement.host_id.is_empty()
                && !requester_host.is_empty()
                && placement.host_id != requester_host
                && peer_hosts.insert(placement.host_id.as_str())
            {
                count += 1;
            }
        }
        count
    }

    pub fn protected_for_host(
        &self,
        requester_host: &str,
        min_copies: u32,
        cloud_external: bool,
    ) -> bool {
        self.independent_copy_count(requester_host, cloud_external) >= min_copies.max(1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub sequence: u64,
    #[serde(default)]
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoConfig {
    pub id: String,
    pub name: String,
    pub min_independent_copies: u32,
    pub created_at: i64,
}

impl Default for RepoConfig {
    fn default() -> Self {
        Self {
            id: "default".into(),
            name: "Default Collection".into(),
            min_independent_copies: 1,
            created_at: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRepoRequest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_min_copies")]
    pub min_independent_copies: u32,
}

fn default_min_copies() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteRecord {
    pub code: String,
    pub repo_id: String,
    pub role: String,
    pub expires_at: i64,
    pub max_uses: u32,
    pub uses: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInviteRequest {
    #[serde(default = "default_read_role")]
    pub role: String,
    #[serde(default = "default_invite_ttl")]
    pub ttl_seconds: i64,
    #[serde(default = "default_max_uses")]
    pub max_uses: u32,
    #[serde(default)]
    pub advertise_server: String,
}

fn default_read_role() -> String {
    "read".into()
}
fn default_invite_ttl() -> i64 {
    86400
}
fn default_max_uses() -> u32 {
    10
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteToken {
    pub server: String,
    pub repo_id: String,
    pub repo_name: String,
    pub invite_code: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cert_fingerprint: String,
}

impl InviteToken {
    pub fn encode(&self) -> Result<String> {
        let json = serde_json::to_vec(self)?;
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        Ok(format!("mm1:{}", encoded))
    }

    pub fn decode(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let Some(payload) = trimmed.strip_prefix("mm1:") else {
            bail!("invite key must start with mm1:");
        };
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInviteResponse {
    pub key: String,
    pub invite: InviteRecord,
    pub token: InviteToken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinRequest {
    pub invite_code: String,
    pub repo_id: String,
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub principal: String,
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub peer_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinResponse {
    pub device_id: String,
    pub secret: String,
    pub peer_secret: String,
    pub repo: RepoConfig,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub id: String,
    pub principal: String,
    pub device_name: String,
    pub role: String,
    pub peer: String,
    pub host_id: String,
    pub write: bool,
    pub revoked: bool,
    pub last_seen: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMemberRequest {
    pub role: Option<String>,
    pub revoked: Option<bool>,
    pub peer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnounceRequest {
    pub revisions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    pub timestamp: i64,
    pub kind: String,
    pub path: String,
    pub detail: String,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoActivity {
    pub repo_id: String,
    pub sequence: u64,
    pub total_files: usize,
    pub protected_files: usize,
    pub conflicts: usize,
    pub active_peers: usize,
    pub bytes_served: u64,
    pub recent: Vec<ActivityEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionAvailability {
    pub revision: String,
    pub path: String,
    pub size: i64,
    pub cloud: bool,
    pub peers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoAvailability {
    pub repo_id: String,
    pub sequence: u64,
    pub items: Vec<RevisionAvailability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterializeReport {
    pub downloaded: usize,
    pub already_present: usize,
    pub unavailable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: String,
    pub protocol_version: u32,
    pub uptime_seconds: u64,
    pub repo_count: usize,
    pub cloud_configured: bool,
    pub cloud_external: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRepoRequest {
    pub name: Option<String>,
    pub min_independent_copies: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoHistoryResponse {
    pub repo_id: String,
    pub sequence: u64,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoEvent {
    pub repo_id: String,
    pub sequence: u64,
    pub kind: String,
    pub path: String,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkSourcesResponse {
    pub revision: String,
    pub peers: Vec<String>,
    pub expires_at: i64,
    #[serde(default)]
    pub grants: BTreeMap<Digest, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreRevisionRequest {
    pub path: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveConflictRequest {
    pub conflict_path: String,
    /// `"keep-main"` deletes the conflict copy; `"keep-conflict"` replaces the main path with the conflict copy.
    pub strategy: String,
}

/// Sign a short-lived HMAC-SHA256 grant authorizing direct peer download of `digest`.
pub fn sign_chunk_grant(peer_secret: &str, digest: &Digest, expires_at: i64) -> String {
    use hmac::{Hmac, Mac};
    type HmacSha256 = Hmac<Sha256>;
    let mut mac = HmacSha256::new_from_slice(peer_secret.as_bytes()).expect("hmac key");
    mac.update(format!("{}:{}", digest.as_str(), expires_at).as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    format!("{}.{}", expires_at, sig)
}

/// Verify an `X-Mirror-Grant` token in constant time and reject expired tokens.
pub fn verify_chunk_grant(
    peer_secret: &str,
    digest: &Digest,
    raw_grant: &str,
    now_unix: i64,
) -> bool {
    use subtle::ConstantTimeEq;
    if peer_secret.len() < 32 || !digest.valid() {
        return false;
    }
    let Some((exp_str, _sig)) = raw_grant.split_once('.') else {
        return false;
    };
    let Ok(expires_at) = exp_str.parse::<i64>() else {
        return false;
    };
    if expires_at < now_unix {
        return false;
    }
    let expected = sign_chunk_grant(peer_secret, digest, expires_at);
    raw_grant.as_bytes().ct_eq(expected.as_bytes()).into()
}

pub fn valid_repo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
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
