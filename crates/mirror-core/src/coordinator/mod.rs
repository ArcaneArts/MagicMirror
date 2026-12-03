mod handlers;
mod merge;
mod persistence;
mod types;

pub use merge::valid_device_id;
pub use types::{Receipt, DEFAULT_REPO_ID};

#[cfg(test)]
pub(crate) use merge::{merge, replay, validate_tree};
#[cfg(test)]
pub(crate) use types::Ledger;

use crate::agent::random_id;
use crate::http_util::{authorized, Client, Device};
use crate::model::{
    hash_bytes, valid_repo_id, Chunk, CreateInviteRequest, CreateInviteResponse, CreateRepoRequest,
    Digest, Entry, InviteRecord, InviteToken, ObjectVersion, PeerPlacement, Proposal, RepoConfig,
};
use crate::store::{LocalStore, RetainedStore};
use anyhow::{bail, Result};
use axum::http::HeaderMap;
use axum::Router;
use chrono::Utc;
use merge::{default_advertise_url, merge as apply_merge, replay as replay_receipt, validate_devices};
use persistence::CoordinatorDb;
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use types::{ClusterState, Ledger as RepoLedger, RepoState, Telemetry};

pub struct Coordinator {
    db: Option<CoordinatorDb>,
    pub peer_secret: String,
    pub cloud: Option<Arc<dyn RetainedStore>>,
    pub cloud_external: bool,
    pub advertise_url: String,
    pub cert_fingerprint: String,
    pub(crate) staging_store: LocalStore,
    pub(crate) telemetry: Telemetry,
}

impl Coordinator {
    pub async fn open(
        dsn: &str,
        devices: Vec<Device>,
        peer_secret: String,
        cloud: Option<Arc<dyn RetainedStore>>,
        cloud_external: bool,
    ) -> Result<Arc<Self>> {
        let initial_devices = validate_devices(devices, &peer_secret)?;
        let db = CoordinatorDb::open_postgres(dsn, initial_devices).await?;
        let staging_dir =
            std::env::temp_dir().join(format!("mirror-staging-{}", std::process::id()));
        Ok(Arc::new(Self {
            db: Some(db),
            peer_secret,
            cloud,
            cloud_external,
            advertise_url: default_advertise_url(8100),
            cert_fingerprint: String::new(),
            staging_store: LocalStore::new(staging_dir),
            telemetry: Telemetry::new(),
        }))
    }

    pub fn open_sqlite(
        db_path: PathBuf,
        staging_dir: PathBuf,
        devices: Vec<Device>,
        peer_secret: String,
        cloud: Option<Arc<dyn RetainedStore>>,
        cloud_external: bool,
        advertise_url: String,
    ) -> Result<Arc<Self>> {
        let initial_devices = validate_devices(devices, &peer_secret)?;
        let db = CoordinatorDb::open_sqlite(&db_path, initial_devices)?;
        Ok(Arc::new(Self {
            db: Some(db),
            peer_secret,
            cloud,
            cloud_external,
            advertise_url,
            cert_fingerprint: String::new(),
            staging_store: LocalStore::new(staging_dir),
            telemetry: Telemetry::new(),
        }))
    }

    #[cfg(test)]
    pub(crate) fn for_unit_test(
        cloud: Option<Arc<dyn RetainedStore>>,
        cloud_external: bool,
    ) -> Self {
        Self {
            db: None,
            peer_secret: "p".repeat(32),
            cloud,
            cloud_external,
            advertise_url: "http://127.0.0.1:8100".into(),
            cert_fingerprint: String::new(),
            staging_store: LocalStore::new(std::env::temp_dir().join("mirror-test-staging")),
            telemetry: Telemetry::new(),
        }
    }
}

pub struct SqliteCoordinatorOptions {
    pub db_path: PathBuf,
    pub staging_dir: PathBuf,
    pub devices: Vec<Device>,
    pub peer_secret: String,
    pub cloud: Option<Arc<dyn RetainedStore>>,
    pub cloud_external: bool,
    pub advertise_url: String,
    pub cert_fingerprint: String,
}

impl Coordinator {
    pub fn open_sqlite_configured(opts: SqliteCoordinatorOptions) -> Result<Arc<Self>> {
        let initial_devices = validate_devices(opts.devices, &opts.peer_secret)?;
        let db = CoordinatorDb::open_sqlite(&opts.db_path, initial_devices)?;
        Ok(Arc::new(Self {
            db: Some(db),
            peer_secret: opts.peer_secret,
            cloud: opts.cloud,
            cloud_external: opts.cloud_external,
            advertise_url: opts.advertise_url,
            cert_fingerprint: opts.cert_fingerprint,
            staging_store: LocalStore::new(opts.staging_dir),
            telemetry: Telemetry::new(),
        }))
    }
}

impl Coordinator {
    pub(crate) async fn read_cluster(&self) -> Result<ClusterState> {
        match &self.db {
            Some(db) => db.read_cluster().await,
            None => bail!("database unavailable"),
        }
    }

    pub(crate) async fn mutate_cluster<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut ClusterState) -> Result<R>,
    {
        match &self.db {
            Some(db) => db.mutate_cluster(f).await,
            None => bail!("database unavailable"),
        }
    }

    pub async fn ensure_repo(&self, req: CreateRepoRequest) -> Result<RepoConfig> {
        if !valid_repo_id(&req.id) {
            bail!("invalid repository ID {:?}", req.id);
        }
        let min_copies = req.min_independent_copies.max(1);
        let name = if req.name.trim().is_empty() {
            req.id.clone()
        } else {
            req.name.trim().to_string()
        };
        self.mutate_cluster(|cluster| {
            let state = cluster
                .repos
                .entry(req.id.clone())
                .or_insert_with(|| RepoState {
                    config: RepoConfig {
                        id: req.id.clone(),
                        name: name.clone(),
                        min_independent_copies: min_copies,
                        created_at: Utc::now().timestamp(),
                    },
                    ledger: RepoLedger::default(),
                });
            state.config.name = name;
            state.config.min_independent_copies = min_copies;
            Ok(state.config.clone())
        })
        .await
    }

    pub async fn create_invite(
        &self,
        repo_id: &str,
        req: CreateInviteRequest,
    ) -> Result<CreateInviteResponse> {
        let role = match req.role.as_str() {
            "read" | "write" | "admin" => req.role.clone(),
            _ => bail!("role must be read, write, or admin"),
        };
        let ttl = req.ttl_seconds.clamp(60, 30 * 86400);
        let max_uses = req.max_uses.max(1);
        let advertise = if req.advertise_server.trim().is_empty() {
            self.advertise_url.clone()
        } else {
            req.advertise_server.trim().trim_end_matches('/').to_string()
        };
        self.mutate_cluster(|cluster| {
            let Some(repo) = cluster.repos.get(repo_id) else {
                bail!("repository {:?} not found", repo_id);
            };
            let code = random_id()[..32].to_string();
            let invite = InviteRecord {
                code: code.clone(),
                repo_id: repo_id.to_string(),
                role: role.clone(),
                expires_at: Utc::now().timestamp() + ttl,
                max_uses,
                uses: 0,
            };
            let token = InviteToken {
                server: advertise,
                repo_id: repo_id.to_string(),
                repo_name: repo.config.name.clone(),
                invite_code: code.clone(),
                role,
                cert_fingerprint: self.cert_fingerprint.clone(),
            };
            let key = token.encode()?;
            cluster.invites.insert(code, invite.clone());
            Ok(CreateInviteResponse { key, invite, token })
        })
        .await
    }

    pub async fn upsert_device(&self, device: Device) -> Result<()> {
        if !valid_device_id(&device.id) || device.secret.len() < 32 {
            bail!("invalid device registration");
        }
        self.mutate_cluster(|cluster| {
            cluster.devices.insert(device.id.clone(), device);
            Ok(())
        })
        .await
    }

    pub async fn list_repos(&self) -> Result<Vec<RepoConfig>> {
        let cluster = self.read_cluster().await?;
        Ok(cluster.repos.values().map(|r| r.config.clone()).collect())
    }

    pub fn router(self: Arc<Self>) -> Router {
        handlers::build_router(self)
    }

    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<crate::model::RepoEvent> {
        self.telemetry.subscribe()
    }

    pub(crate) async fn authenticate(
        &self,
        headers: &HeaderMap,
        repo_id: Option<&str>,
    ) -> Option<Device> {
        let cluster = self.read_cluster().await.ok()?;
        for device in cluster.devices.values() {
            if !device.revoked && authorized(headers, &device.secret) {
                if let Some(rid) = repo_id {
                    if !device.can_access_repo(rid) {
                        return None;
                    }
                }
                self.telemetry.touch_device(&device.id);
                return Some(device.clone());
            }
        }
        None
    }

    pub(crate) async fn verify_entry_protection(&self, entry: &Entry) -> Result<()> {
        let Some(cloud) = &self.cloud else {
            bail!("no cloud store");
        };
        let Some(manifest) = &entry.manifest else {
            bail!("missing manifest");
        };
        let Some(catalog_ver) = &entry.cloud_catalog else {
            bail!("missing cloud catalog");
        };
        let catalog_bytes = serde_json::to_vec(manifest)?;
        cloud
            .verify(&hash_bytes(&catalog_bytes), catalog_ver)
            .await?;
        for (digest, version) in &entry.cloud {
            cloud.verify(digest, version).await?;
        }
        Ok(())
    }

    /// Verify that at least `min_copies` independent failure domains outside `requester_host`
    /// currently hold readable, verified bytes for `entry`.
    pub(crate) async fn verify_independent_durability(
        &self,
        cluster: &ClusterState,
        entry: &Entry,
        requester_host: &str,
        min_copies: u32,
    ) -> Result<()> {
        let Some(manifest) = &entry.manifest else {
            bail!("missing manifest");
        };
        let mut verified_domains = 0u32;
        if self.cloud_external
            && self.cloud.is_some()
            && entry.protected()
            && self.verify_entry_protection(entry).await.is_ok()
        {
            verified_domains += 1;
        }
        let mut seen_hosts: HashSet<String> = HashSet::new();
        for (peer_id, placement) in &entry.peers {
            if verified_domains >= min_copies.max(1) {
                break;
            }
            if placement.host_id.is_empty()
                || requester_host.is_empty()
                || placement.host_id == requester_host
                || seen_hosts.contains(&placement.host_id)
            {
                continue;
            }
            let Some(dev) = cluster.devices.get(peer_id) else {
                continue;
            };
            if dev.revoked || dev.peer.is_empty() {
                continue;
            }
            let peer_client = Client::new(&dev.peer, &self.peer_secret);
            let mut all_ok = true;
            for chunk in &manifest.chunks {
                if peer_client
                    .get_object(&format!("/v1/chunks/{}", chunk.digest), chunk)
                    .await
                    .is_err()
                {
                    all_ok = false;
                    break;
                }
            }
            if all_ok {
                seen_hosts.insert(placement.host_id.clone());
                verified_domains += 1;
            }
        }
        if verified_domains >= min_copies.max(1) {
            Ok(())
        } else {
            bail!("insufficient verified independent copies")
        }
    }

    pub(crate) async fn fetch_verified_chunk(
        &self,
        cluster: &ClusterState,
        entry: &Entry,
        chunk: &Chunk,
        index: usize,
    ) -> Result<(String, Vec<u8>)> {
        let mut peer_ids: Vec<String> = entry.peers.keys().cloned().collect();
        if !entry.origin.is_empty() && !peer_ids.contains(&entry.origin) {
            peer_ids.insert(0, entry.origin.clone());
        }
        let now = Utc::now().timestamp();
        peer_ids.sort_by_key(|pid| {
            let seen = self.telemetry.last_seen_of(pid);
            let online = if now - seen <= 60 { 0u8 } else { 1u8 };
            (online, std::cmp::Reverse(seen))
        });
        let has_cloud = self.cloud.is_some()
            && entry
                .cloud
                .get(&chunk.digest)
                .map(|v| !v.version.is_empty())
                .unwrap_or(false);

        let try_cloud = || async {
            let cloud = self
                .cloud
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no cloud"))?;
            let ver = entry
                .cloud
                .get(&chunk.digest)
                .ok_or_else(|| anyhow::anyhow!("no cloud version"))?;
            let data = cloud.read(&chunk.digest, ver).await?;
            if data.len() != chunk.size || hash_bytes(&data) != chunk.digest {
                bail!("cloud checksum mismatch");
            }
            Ok::<(String, Vec<u8>), anyhow::Error>(("minio".to_string(), data))
        };

        let try_peers = || async {
            if !peer_ids.is_empty() {
                let start = index % peer_ids.len();
                for offset in 0..peer_ids.len() {
                    let pid = &peer_ids[(start + offset) % peer_ids.len()];
                    let Some(dev) = cluster.devices.get(pid) else {
                        continue;
                    };
                    if dev.revoked || dev.peer.is_empty() {
                        continue;
                    }
                    let client = Client::new(&dev.peer, &self.peer_secret);
                    if let Ok(data) = client
                        .get_object(&format!("/v1/chunks/{}", chunk.digest), chunk)
                        .await
                    {
                        return Ok(("peer".to_string(), data));
                    }
                }
            }
            if let Ok(data) = self.staging_store.read(&chunk.digest) {
                if data.len() == chunk.size {
                    return Ok(("peer".to_string(), data));
                }
            }
            bail!("no verified peer copy available")
        };

        let prefer_cloud = index % 2 == 1 && has_cloud;
        if prefer_cloud {
            if let Ok(res) = try_cloud().await {
                return Ok(res);
            }
            try_peers().await
        } else {
            if let Ok(res) = try_peers().await {
                return Ok(res);
            }
            try_cloud().await
        }
    }

    async fn place(&self, device: &Device, entry: &mut Entry) -> Result<()> {
        let Some(manifest) = entry.manifest.clone() else {
            return Ok(());
        };
        let mut full = Sha256::new();
        let mut versions: BTreeMap<Digest, ObjectVersion> = BTreeMap::new();
        let mut cloud_err: Option<anyhow::Error> = None;

        for chunk in &manifest.chunks {
            let data = if !device.peer.is_empty() {
                let peer = Client::new(&device.peer, &self.peer_secret);
                peer.get_object(&format!("/v1/chunks/{}", chunk.digest), chunk)
                    .await
                    .map_err(|e| anyhow::anyhow!("unverified origin placement: {}", e))?
            } else {
                let bytes = self
                    .staging_store
                    .read(&chunk.digest)
                    .map_err(|e| anyhow::anyhow!("unverified staged chunk: {}", e))?;
                if bytes.len() != chunk.size || hash_bytes(&bytes) != chunk.digest {
                    bail!("staged chunk checksum mismatch");
                }
                bytes
            };
            full.update(&data);
            if let Some(cloud) = &self.cloud {
                if cloud_err.is_none() {
                    match cloud.put(&chunk.digest, &data).await {
                        Ok(version) => {
                            versions.insert(chunk.digest.clone(), version);
                        }
                        Err(e) => cloud_err = Some(e),
                    }
                }
            }
        }

        if Digest(hex::encode(full.finalize())) != manifest.digest {
            bail!("assembled manifest digest mismatch");
        }

        if !device.peer.is_empty() {
            entry.peers.insert(
                device.id.clone(),
                PeerPlacement {
                    host_id: device.host_id.clone(),
                    verified_at: Utc::now().timestamp(),
                },
            );
        }

        if let Some(cloud) = &self.cloud {
            if cloud_err.is_none() {
                let data = serde_json::to_vec(&manifest)?;
                match cloud.put(&hash_bytes(&data), &data).await {
                    Ok(catalog) => {
                        entry.cloud_catalog = Some(catalog);
                        entry.cloud = versions;
                    }
                    Err(e) => cloud_err = Some(e),
                }
            }
        }
        if let Some(err) = cloud_err {
            tracing::warn!(error = %err, "cloud placement unavailable; file is not protected by cloud");
        }
        Ok(())
    }

    pub(crate) async fn commit(
        &self,
        repo_id: &str,
        device: &Device,
        proposal: Proposal,
    ) -> Result<Receipt> {
        let body = serde_json::to_vec(&proposal)?;
        let key = format!("{}:{}", device.id, proposal.id);
        let cluster = self.read_cluster().await?;
        let Some(repo) = cluster.repos.get(repo_id) else {
            bail!("repository {:?} not found", repo_id);
        };
        if let Some(receipt) = repo.ledger.receipts.get(&key) {
            return replay_receipt(receipt, &body);
        }

        let mut staged = Vec::with_capacity(proposal.changes.len());
        for (index, change) in proposal.changes.iter().enumerate() {
            let mut entry = Entry {
                path: change.path.clone(),
                origin: device.id.clone(),
                manifest: change.manifest.clone(),
                revision: hash_bytes(format!("{}:{}:{}", repo_id, key, index).as_bytes()).0,
                cloud: BTreeMap::new(),
                cloud_catalog: None,
                peers: BTreeMap::new(),
                conflict: false,
            };
            if entry.manifest.is_some() {
                self.place(device, &mut entry).await?;
            }
            staged.push(entry);
        }

        let (receipt, seq) = self
            .mutate_cluster(|cluster| {
                let Some(repo) = cluster.repos.get_mut(repo_id) else {
                    bail!("repository {:?} not found", repo_id);
                };
                if let Some(existing) = repo.ledger.receipts.get(&key) {
                    return Ok((replay_receipt(existing, &body)?, repo.ledger.head.sequence));
                }
                let result = apply_merge(&mut repo.ledger, &device.id, &proposal.changes, staged)?;
                let receipt = Receipt {
                    body_hash: hash_bytes(&body),
                    result,
                };
                repo.ledger.receipts.insert(key, receipt.clone());
                Ok((receipt, repo.ledger.head.sequence))
            })
            .await?;

        for res in &receipt.result {
            let size = res.manifest.as_ref().map(|m| m.size).unwrap_or(0);
            let kind = if res.conflict {
                "conflict"
            } else if res.manifest.is_none() {
                "delete"
            } else {
                "commit"
            };
            self.telemetry.record_event(
                repo_id,
                kind,
                &res.path,
                &format!("committed by {}", device.id),
                size,
            );
            self.telemetry.publish_event(repo_id, seq, kind, &res.path);
        }
        Ok(receipt)
    }
}
