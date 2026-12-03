use crate::agent::random_id;
use crate::http_util::{
    authorized, detect_lan_ip, local_host_id, valid_endpoint_url, Client, Device,
};
use crate::model::{
    hash_bytes, valid_path, valid_repo_id, validate_proposal, ActivityEvent, AnnounceRequest,
    Change, Chunk, CreateInviteRequest, CreateInviteResponse, CreateRepoRequest, Digest, Entry,
    HealthResponse, InviteRecord, InviteToken, JoinRequest, JoinResponse, MemberView,
    ObjectVersion, PeerPlacement, Proposal, RepoActivity, RepoAvailability, RepoConfig,
    RepoHistoryResponse, RevisionAvailability, Snapshot, UpdateMemberRequest, UpdateRepoRequest,
};
use crate::store::{LocalStore, RetainedStore};
use anyhow::{bail, Result};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use rusqlite::Connection as SqliteConnection;
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;
use tokio_postgres::NoTls;
use unicode_normalization::UnicodeNormalization;

pub const DEFAULT_REPO_ID: &str = "default";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    #[serde(rename = "bodyHash")]
    pub body_hash: Digest,
    pub result: Vec<Entry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Ledger {
    pub head: Snapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<Snapshot>,
    #[serde(default)]
    pub history: BTreeMap<String, Entry>,
    #[serde(default)]
    pub receipts: BTreeMap<String, Receipt>,
}

impl Ledger {
    pub(crate) fn projected(&mut self) -> &mut Snapshot {
        if self.projection.is_none() {
            let mut entries = BTreeMap::new();
            for (name, entry) in &self.head.entries {
                if entry.manifest.is_none() || entry.protected() {
                    entries.insert(name.clone(), entry.clone());
                }
            }
            self.projection = Some(Snapshot {
                sequence: self.head.sequence,
                entries,
            });
        }
        self.projection.as_mut().unwrap()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct RepoState {
    #[serde(default)]
    pub config: RepoConfig,
    #[serde(default)]
    pub ledger: Ledger,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ClusterState {
    #[serde(default)]
    pub repos: BTreeMap<String, RepoState>,
    #[serde(default)]
    pub devices: BTreeMap<String, Device>,
    #[serde(default)]
    pub invites: BTreeMap<String, InviteRecord>,
}

impl ClusterState {
    fn ensure_default_repo(&mut self) {
        self.repos
            .entry(DEFAULT_REPO_ID.to_string())
            .or_insert_with(|| RepoState {
                config: RepoConfig {
                    id: DEFAULT_REPO_ID.into(),
                    name: "Default Collection".into(),
                    min_independent_copies: 1,
                    created_at: Utc::now().timestamp(),
                },
                ledger: Ledger::default(),
            });
    }
}

enum CoordinatorDb {
    Postgres(Arc<AsyncMutex<tokio_postgres::Client>>),
    Sqlite(Arc<StdMutex<SqliteConnection>>),
}

struct Telemetry {
    started_at: i64,
    bytes_served: AtomicU64,
    last_seen: StdMutex<HashMap<String, i64>>,
    events: StdMutex<HashMap<String, VecDeque<ActivityEvent>>>,
}

impl Telemetry {
    fn new() -> Self {
        Self {
            started_at: Utc::now().timestamp(),
            bytes_served: AtomicU64::new(0),
            last_seen: StdMutex::new(HashMap::new()),
            events: StdMutex::new(HashMap::new()),
        }
    }

    fn touch_device(&self, device_id: &str) {
        if let Ok(mut map) = self.last_seen.lock() {
            map.insert(device_id.to_string(), Utc::now().timestamp());
        }
    }

    fn last_seen_of(&self, device_id: &str) -> i64 {
        self.last_seen
            .lock()
            .ok()
            .and_then(|m| m.get(device_id).copied())
            .unwrap_or(0)
    }

    fn record_event(&self, repo_id: &str, kind: &str, path: &str, detail: &str, bytes: i64) {
        if let Ok(mut map) = self.events.lock() {
            let queue = map.entry(repo_id.to_string()).or_default();
            queue.push_front(ActivityEvent {
                timestamp: Utc::now().timestamp(),
                kind: kind.to_string(),
                path: path.to_string(),
                detail: detail.to_string(),
                bytes,
            });
            while queue.len() > 50 {
                queue.pop_back();
            }
        }
    }

    fn recent_events(&self, repo_id: &str) -> Vec<ActivityEvent> {
        self.events
            .lock()
            .ok()
            .and_then(|m| m.get(repo_id).map(|q| q.iter().cloned().collect()))
            .unwrap_or_default()
    }
}

pub struct Coordinator {
    db: Option<CoordinatorDb>,
    pub peer_secret: String,
    pub cloud: Option<Arc<dyn RetainedStore>>,
    pub cloud_external: bool,
    pub advertise_url: String,
    staging_store: LocalStore,
    telemetry: Telemetry,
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
        let config = tokio_postgres::Config::from_str(dsn)?;
        let (client, connection) = config.connect(NoTls).await?;
        tokio::spawn(async move {
            if let Err(err) = connection.await {
                tracing::error!(error = %err, "postgres connection error");
            }
        });

        client
            .batch_execute(
                r#"
                CREATE TABLE IF NOT EXISTS mirror_cluster (
                    singleton boolean PRIMARY KEY CHECK(singleton),
                    state jsonb NOT NULL
                );
                "#,
            )
            .await?;

        let existing: Option<String> = client
            .query_opt("SELECT state::text FROM mirror_cluster WHERE singleton", &[])
            .await?
            .map(|r| r.get(0));

        let mut cluster: ClusterState = match existing {
            Some(raw) => serde_json::from_str(&raw)?,
            None => ClusterState::default(),
        };
        cluster.ensure_default_repo();
        for (id, dev) in initial_devices {
            cluster.devices.entry(id).or_insert(dev);
        }
        let encoded = serde_json::to_string(&cluster)?;
        client
            .execute(
                "INSERT INTO mirror_cluster VALUES (true, $1::text::jsonb) ON CONFLICT (singleton) DO UPDATE SET state = EXCLUDED.state",
                &[&encoded],
            )
            .await?;

        let staging_dir = std::env::temp_dir().join(format!("mirror-staging-{}", std::process::id()));
        Ok(Arc::new(Self {
            db: Some(CoordinatorDb::Postgres(Arc::new(AsyncMutex::new(client)))),
            peer_secret,
            cloud,
            cloud_external,
            advertise_url: default_advertise_url(8100),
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
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = SqliteConnection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS mirror_cluster (id INTEGER PRIMARY KEY CHECK (id=1), state BLOB NOT NULL);",
        )?;
        let existing: Option<Vec<u8>> = conn
            .query_row("SELECT state FROM mirror_cluster WHERE id=1", [], |r| {
                r.get(0)
            })
            .ok();
        let mut cluster: ClusterState = match existing {
            Some(raw) => serde_json::from_slice(&raw)?,
            None => ClusterState::default(),
        };
        cluster.ensure_default_repo();
        for (id, dev) in initial_devices {
            cluster.devices.entry(id).or_insert(dev);
        }
        let encoded = serde_json::to_vec(&cluster)?;
        conn.execute(
            "INSERT INTO mirror_cluster VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET state = excluded.state",
            rusqlite::params![encoded],
        )?;

        Ok(Arc::new(Self {
            db: Some(CoordinatorDb::Sqlite(Arc::new(StdMutex::new(conn)))),
            peer_secret,
            cloud,
            cloud_external,
            advertise_url,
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
            staging_store: LocalStore::new(std::env::temp_dir().join("mirror-test-staging")),
            telemetry: Telemetry::new(),
        }
    }

    async fn read_cluster(&self) -> Result<ClusterState> {
        match &self.db {
            Some(CoordinatorDb::Postgres(db)) => {
                let client = db.lock().await;
                let row = client
                    .query_one(
                        "SELECT state::text FROM mirror_cluster WHERE singleton",
                        &[],
                    )
                    .await?;
                let raw: String = row.get(0);
                Ok(serde_json::from_str(&raw)?)
            }
            Some(CoordinatorDb::Sqlite(db)) => {
                let conn = db.lock().unwrap();
                let raw: Vec<u8> =
                    conn.query_row("SELECT state FROM mirror_cluster WHERE id=1", [], |r| {
                        r.get(0)
                    })?;
                Ok(serde_json::from_slice(&raw)?)
            }
            None => bail!("database unavailable"),
        }
    }

    async fn mutate_cluster<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut ClusterState) -> Result<R>,
    {
        match &self.db {
            Some(CoordinatorDb::Postgres(db)) => {
                let mut client = db.lock().await;
                let tx = client.transaction().await?;
                let row = tx
                    .query_one(
                        "SELECT state::text FROM mirror_cluster WHERE singleton FOR UPDATE",
                        &[],
                    )
                    .await?;
                let raw: String = row.get(0);
                let mut cluster: ClusterState = serde_json::from_str(&raw)?;
                let out = f(&mut cluster)?;
                let encoded = serde_json::to_string(&cluster)?;
                tx.execute(
                    "UPDATE mirror_cluster SET state=$1::text::jsonb WHERE singleton",
                    &[&encoded],
                )
                .await?;
                tx.commit().await?;
                Ok(out)
            }
            Some(CoordinatorDb::Sqlite(db)) => {
                let mut conn = db.lock().unwrap();
                let tx = conn.transaction()?;
                let raw: Vec<u8> =
                    tx.query_row("SELECT state FROM mirror_cluster WHERE id=1", [], |r| {
                        r.get(0)
                    })?;
                let mut cluster: ClusterState = serde_json::from_slice(&raw)?;
                let out = f(&mut cluster)?;
                let encoded = serde_json::to_vec(&cluster)?;
                tx.execute(
                    "UPDATE mirror_cluster SET state=?1 WHERE id=1",
                    rusqlite::params![encoded],
                )?;
                tx.commit()?;
                Ok(out)
            }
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
                    ledger: Ledger::default(),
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
        Router::new()
            // Legacy v1 default-repo routes (100% backward compatible)
            .route("/v1/snapshot", get(handle_default_snapshot))
            .route("/v1/projection", get(handle_default_projection))
            .route("/v1/files/{revision}", get(handle_default_projected_file))
            .route("/v1/commit", post(handle_default_commit))
            .route("/v1/objects/{revision}/{digest}", get(handle_default_object))
            .route("/v1/protection/{revision}", get(handle_default_protection))
            .route("/v1/protection-match", get(handle_default_protection_match))
            // Health & multi-repo + Resilio-style invite & management routes
            .route("/v1/health", get(handle_health))
            .route("/v1/join", post(handle_join))
            .route("/v1/repos", get(handle_list_repos).post(handle_create_repo))
            .route(
                "/v1/repos/{repo_id}",
                get(handle_get_repo).patch(handle_update_repo),
            )
            .route("/v1/repos/{repo_id}/snapshot", get(handle_repo_snapshot))
            .route(
                "/v1/repos/{repo_id}/projection",
                get(handle_repo_projection),
            )
            .route(
                "/v1/repos/{repo_id}/files/{revision}",
                get(handle_repo_projected_file),
            )
            .route("/v1/repos/{repo_id}/commit", post(handle_repo_commit))
            .route(
                "/v1/repos/{repo_id}/chunks/{digest}",
                post(handle_repo_upload_chunk),
            )
            .route(
                "/v1/repos/{repo_id}/objects/{revision}/{digest}",
                get(handle_repo_object),
            )
            .route(
                "/v1/repos/{repo_id}/protection/{revision}",
                get(handle_repo_protection),
            )
            .route(
                "/v1/repos/{repo_id}/protection-match",
                get(handle_repo_protection_match),
            )
            .route("/v1/repos/{repo_id}/announce", post(handle_repo_announce))
            .route(
                "/v1/repos/{repo_id}/unannounce",
                post(handle_repo_unannounce),
            )
            .route(
                "/v1/repos/{repo_id}/availability",
                get(handle_repo_availability),
            )
            .route(
                "/v1/repos/{repo_id}/invites",
                get(handle_list_repo_invites).post(handle_repo_invite),
            )
            .route(
                "/v1/repos/{repo_id}/invites/{code}",
                axum::routing::delete(handle_revoke_repo_invite),
            )
            .route("/v1/repos/{repo_id}/members", get(handle_repo_members))
            .route(
                "/v1/repos/{repo_id}/members/{device_id}",
                patch(handle_repo_update_member).delete(handle_repo_delete_member),
            )
            .route("/v1/repos/{repo_id}/activity", get(handle_repo_activity))
            .route("/v1/repos/{repo_id}/history", get(handle_repo_history))
            .layer(DefaultBodyLimit::max(32 << 20))
            .with_state(self)
    }

    async fn authenticate(&self, headers: &HeaderMap, repo_id: Option<&str>) -> Option<Device> {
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
    async fn verify_independent_durability(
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

    async fn fetch_verified_chunk(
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
        // Rank recently-seen online peers first so chunk reads pick the fastest live sources.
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
            let cloud = self.cloud.as_ref().ok_or_else(|| anyhow::anyhow!("no cloud"))?;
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
            // Fallback to coordinator staging CAS (for direct-uploaded chunks).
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
                // Direct-upload path (e.g., writable macOS File Provider client).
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
                if cloud_err.is_none() && !versions.contains_key(&chunk.digest) {
                    match cloud.put(&chunk.digest, &data).await {
                        Ok(ver) => {
                            versions.insert(chunk.digest.clone(), ver);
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

    async fn commit(&self, repo_id: &str, device: &Device, proposal: Proposal) -> Result<Receipt> {
        let body = serde_json::to_vec(&proposal)?;
        let key = format!("{}:{}", device.id, proposal.id);
        let cluster = self.read_cluster().await?;
        let Some(repo) = cluster.repos.get(repo_id) else {
            bail!("repository {:?} not found", repo_id);
        };
        if let Some(receipt) = repo.ledger.receipts.get(&key) {
            return replay(receipt, &body);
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

        let receipt = self
            .mutate_cluster(|cluster| {
                let Some(repo) = cluster.repos.get_mut(repo_id) else {
                    bail!("repository {:?} not found", repo_id);
                };
                if let Some(existing) = repo.ledger.receipts.get(&key) {
                    return replay(existing, &body);
                }
                let result = merge(&mut repo.ledger, &device.id, &proposal.changes, staged)?;
                let receipt = Receipt {
                    body_hash: hash_bytes(&body),
                    result,
                };
                repo.ledger.receipts.insert(key, receipt.clone());
                Ok(receipt)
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
        }
        Ok(receipt)
    }
}

fn validate_devices(devices: Vec<Device>, peer_secret: &str) -> Result<BTreeMap<String, Device>> {
    if peer_secret.len() < 32 {
        bail!("peer secret must be at least 32 characters");
    }
    let mut map: BTreeMap<String, Device> = BTreeMap::new();
    for mut device in devices {
        if !valid_device_id(&device.id)
            || device.secret.len() < 32
            || device.secret == peer_secret
            || (!device.peer.is_empty() && !valid_endpoint_url(&device.peer))
        {
            bail!("invalid device ID, secret, or peer URL");
        }
        for existing in map.values() {
            if existing.id == device.id || existing.secret == device.secret {
                bail!("duplicate device ID or secret");
            }
        }
        if device.role.is_empty() {
            device.role = if device.write { "write" } else { "read" }.to_string();
        }
        map.insert(device.id.clone(), device);
    }
    Ok(map)
}

fn default_advertise_url(port: u16) -> String {
    match detect_lan_ip() {
        Some(ip) => format!("http://{}:{}", ip, port),
        None => format!("http://127.0.0.1:{}", port),
    }
}

pub fn valid_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id != "cloud"
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

pub(crate) fn replay(receipt: &Receipt, body: &[u8]) -> Result<Receipt> {
    if receipt.body_hash != hash_bytes(body) {
        bail!("operation ID already used with a different body");
    }
    Ok(receipt.clone())
}

pub(crate) fn merge(
    state: &mut Ledger,
    device: &str,
    changes: &[Change],
    staged: Vec<Entry>,
) -> Result<Vec<Entry>> {
    let _ = state.projected();
    let mut result = Vec::with_capacity(changes.len());
    for (change, mut entry) in changes.iter().zip(staged.into_iter()) {
        let current = state.head.entries.get(&change.path).cloned();
        let current_rev = current.as_ref().map(|e| e.revision.as_str()).unwrap_or("");
        if current_rev != change.base {
            if let (Some(mut curr), Some(inc_manifest)) = (current.clone(), &entry.manifest) {
                if let Some(curr_manifest) = &curr.manifest {
                    if curr_manifest.equal_content(inc_manifest) {
                        if !curr.protected() && entry.protected() {
                            for (pid, pl) in curr.peers {
                                entry.peers.entry(pid).or_insert(pl);
                            }
                            state.head.entries.insert(change.path.clone(), entry.clone());
                            state
                                .projection
                                .as_mut()
                                .unwrap()
                                .entries
                                .insert(change.path.clone(), entry.clone());
                            state.history.insert(entry.revision.clone(), entry.clone());
                            result.push(entry);
                            continue;
                        }
                        for (pid, pl) in entry.peers {
                            curr.peers.insert(pid, pl);
                        }
                        state.head.entries.insert(change.path.clone(), curr.clone());
                        state.history.insert(curr.revision.clone(), curr.clone());
                        result.push(curr);
                        continue;
                    }
                }
            }
            entry.conflict = true;
            if entry.manifest.is_some() {
                let short_rev = &entry.revision[..10.min(entry.revision.len())];
                entry.path = format!("{}.conflict-{}-{}", entry.path, device, short_rev);
            }
        }
        if !entry.conflict || entry.manifest.is_some() {
            state.head.entries.insert(entry.path.clone(), entry.clone());
            if entry.manifest.is_none() || entry.protected() {
                state
                    .projection
                    .as_mut()
                    .unwrap()
                    .entries
                    .insert(entry.path.clone(), entry.clone());
            }
        }
        state.history.insert(entry.revision.clone(), entry.clone());
        result.push(entry);
    }
    validate_tree(&state.head.entries)?;
    state.head.sequence += 1;
    state.projection.as_mut().unwrap().sequence = state.head.sequence;
    Ok(result)
}

pub(crate) fn validate_tree(entries: &BTreeMap<String, Entry>) -> Result<()> {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut files: HashSet<String> = HashSet::new();
    for entry in entries.values() {
        if entry.manifest.is_none() {
            continue;
        }
        if !valid_path(&entry.path) {
            bail!("generated path cannot be represented: {:?}", entry.path);
        }
        let parts: Vec<&str> = entry.path.split('/').collect();
        for index in 0..parts.len() {
            let name = parts[..=index].join("/");
            let key: String = name.nfc().collect::<String>().to_lowercase();
            if let Some(previous) = names.get(&key) {
                if previous != &name {
                    bail!(
                        "case or normalization collision: {:?} and {:?}",
                        previous,
                        name
                    );
                }
            }
            if index + 1 == parts.len() {
                files.insert(key.clone());
            }
            names.insert(key, name);
        }
    }
    for (key, orig) in &names {
        let mut slice = key.as_str();
        while let Some(idx) = slice.rfind('/') {
            slice = &slice[..idx];
            if files.contains(slice) {
                bail!("file collides with ancestor of {:?}", orig);
            }
        }
    }
    Ok(())
}

fn text_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, msg.into()).into_response()
}

// --- Legacy default-repo wrappers ---

async fn handle_default_snapshot(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
) -> Response {
    handle_snapshot_inner(coord, headers, DEFAULT_REPO_ID).await
}

async fn handle_default_projection(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
) -> Response {
    handle_projection_inner(coord, headers, DEFAULT_REPO_ID).await
}

async fn handle_default_projected_file(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(revision): AxumPath<String>,
) -> Response {
    handle_projected_file_inner(coord, headers, DEFAULT_REPO_ID, revision).await
}

async fn handle_default_commit(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    handle_commit_inner(coord, headers, DEFAULT_REPO_ID, body).await
}

async fn handle_default_object(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((revision, digest)): AxumPath<(String, String)>,
) -> Response {
    handle_object_inner(coord, headers, DEFAULT_REPO_ID, revision, digest).await
}

async fn handle_default_protection(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(revision): AxumPath<String>,
) -> Response {
    handle_protection_inner(coord, headers, DEFAULT_REPO_ID, revision).await
}

async fn handle_default_protection_match(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    Query(query): Query<ProtectionMatchQuery>,
) -> Response {
    handle_protection_match_inner(coord, headers, DEFAULT_REPO_ID, query).await
}

// --- Multi-repo wrappers ---

async fn handle_repo_snapshot(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    handle_snapshot_inner(coord, headers, &repo_id).await
}

async fn handle_repo_projection(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    handle_projection_inner(coord, headers, &repo_id).await
}

async fn handle_repo_projected_file(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, revision)): AxumPath<(String, String)>,
) -> Response {
    handle_projected_file_inner(coord, headers, &repo_id, revision).await
}

async fn handle_repo_commit(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    body: axum::body::Bytes,
) -> Response {
    handle_commit_inner(coord, headers, &repo_id, body).await
}

async fn handle_repo_object(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, revision, digest)): AxumPath<(String, String, String)>,
) -> Response {
    handle_object_inner(coord, headers, &repo_id, revision, digest).await
}

async fn handle_repo_protection(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, revision)): AxumPath<(String, String)>,
) -> Response {
    handle_protection_inner(coord, headers, &repo_id, revision).await
}

async fn handle_repo_protection_match(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Query(query): Query<ProtectionMatchQuery>,
) -> Response {
    handle_protection_match_inner(coord, headers, &repo_id, query).await
}

// --- Shared handler implementations ---

async fn handle_snapshot_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
) -> Response {
    if coord.authenticate(&headers, Some(repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "read collection failed"),
    };
    let Some(repo) = cluster.repos.get(repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    Json(repo.ledger.head.clone()).into_response()
}

async fn handle_projection_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let mut cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get_mut(repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let min_copies = repo.config.min_independent_copies.max(1);

    // If cloud_external is configured, start from the durable cloud projection.
    // Additionally include any revision protected by independent peer hosts outside `device.host_id`.
    let has_remote_peer_host = !device.host_id.is_empty()
        && cluster.devices.values().any(|d| {
            !d.revoked && !d.peer.is_empty() && !d.host_id.is_empty() && d.host_id != device.host_id
        });
    if !coord.cloud_external && !has_remote_peer_host {
        return text_error(
            StatusCode::CONFLICT,
            "File Provider requires an external cloud provider or an independent remote peer",
        );
    }
    let mut snapshot = repo.ledger.projected().clone();
    if has_remote_peer_host {
        for (path, entry) in &repo.ledger.head.entries {
            if entry.manifest.is_none()
                || entry.protected_for_host(&device.host_id, min_copies, coord.cloud_external)
            {
                snapshot.entries.insert(path.clone(), entry.clone());
            }
        }
    }
    Json(snapshot).into_response()
}

async fn handle_projected_file_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
    revision: String,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let Some(entry) = repo.ledger.history.get(&revision) else {
        return text_error(StatusCode::CONFLICT, "exact protected revision required");
    };
    let min_copies = repo.config.min_independent_copies.max(1);
    if !entry.protected_for_host(&device.host_id, min_copies, coord.cloud_external) {
        return text_error(StatusCode::CONFLICT, "exact protected revision required");
    }
    if coord
        .verify_independent_durability(&cluster, entry, &device.host_id, min_copies)
        .await
        .is_err()
    {
        return text_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "retained bytes could not be verified",
        );
    }
    let manifest = entry.manifest.as_ref().unwrap();
    let mut assembled = Vec::with_capacity(manifest.size as usize);
    for (index, chunk) in manifest.chunks.iter().enumerate() {
        let fetched = if let (true, Some(cloud), true) =
            (coord.cloud_external, coord.cloud.as_ref(), entry.protected())
        {
            match cloud.read(&chunk.digest, &entry.cloud[&chunk.digest]).await {
                Ok(data) if data.len() == chunk.size => Ok(data),
                _ => coord
                    .fetch_verified_chunk(&cluster, entry, chunk, index)
                    .await
                    .map(|(_, d)| d),
            }
        } else {
            coord
                .fetch_verified_chunk(&cluster, entry, chunk, index)
                .await
                .map(|(_, d)| d)
        };
        match fetched {
            Ok(data) if data.len() == chunk.size => assembled.extend_from_slice(&data),
            _ => {
                tracing::warn!(revision = %entry.revision, "File Provider download interrupted");
                return text_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "File Provider download interrupted",
                );
            }
        }
    }
    coord
        .telemetry
        .bytes_served
        .fetch_add(assembled.len() as u64, Ordering::Relaxed);
    coord.telemetry.record_event(
        repo_id,
        "download",
        &entry.path,
        &format!("served to {}", device.id),
        manifest.size,
    );
    tracing::info!(
        revision = %entry.revision,
        size = manifest.size,
        "File Provider fetched verified contents"
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, assembled.len().to_string())
        .body(Body::from(assembled))
        .unwrap()
}

async fn handle_commit_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
    body: axum::body::Bytes,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !device.can_write() {
        return text_error(StatusCode::FORBIDDEN, "device cannot write");
    }
    let proposal: Proposal = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return text_error(StatusCode::BAD_REQUEST, "invalid proposal"),
    };
    if let Err(err) = validate_proposal(&proposal) {
        return text_error(StatusCode::BAD_REQUEST, err.to_string());
    }
    match tokio::time::timeout(
        Duration::from_secs(25),
        coord.commit(repo_id, &device, proposal),
    )
    .await
    {
        Ok(Ok(receipt)) => Json(receipt).into_response(),
        Ok(Err(err)) => text_error(StatusCode::CONFLICT, err.to_string()),
        Err(_) => text_error(StatusCode::CONFLICT, "commit timed out"),
    }
}

async fn handle_repo_upload_chunk(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, digest_raw)): AxumPath<(String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !device.can_write() {
        return text_error(StatusCode::FORBIDDEN, "device cannot write");
    }
    let expected = Digest(digest_raw);
    if !expected.valid() || hash_bytes(&body) != expected {
        return text_error(StatusCode::BAD_REQUEST, "chunk digest mismatch");
    }
    if let Err(err) = coord.staging_store.write(&body) {
        return text_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_object_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
    revision: String,
    digest_raw: String,
) -> Response {
    if coord.authenticate(&headers, Some(repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(repo_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let digest = Digest(digest_raw);
    let Some(entry) = repo.ledger.history.get(&revision) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(manifest) = &entry.manifest else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !digest.valid() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some((index, target)) = manifest
        .chunks
        .iter()
        .enumerate()
        .find(|(_, c)| c.digest == digest)
        .map(|(i, c)| (i, c.clone()))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };

    match coord
        .fetch_verified_chunk(&cluster, entry, &target, index)
        .await
    {
        Ok((label, data)) => {
            coord
                .telemetry
                .bytes_served
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            tracing::info!(
                source = %label,
                revision = %entry.revision,
                digest = %digest,
                "served verified chunk"
            );
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(data))
                .unwrap()
        }
        Err(_) => text_error(StatusCode::SERVICE_UNAVAILABLE, "no verified copy available"),
    }
}

async fn handle_protection_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
    revision: String,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let min_copies = repo.config.min_independent_copies.max(1);
    let Some(entry) = repo.ledger.history.get(&revision) else {
        return text_error(
            StatusCode::CONFLICT,
            "exact revision has no retained placement",
        );
    };
    if !entry.protected_for_host(&device.host_id, min_copies, coord.cloud_external) {
        return text_error(
            StatusCode::CONFLICT,
            "no independent provider holds a retained copy of this exact revision",
        );
    }
    if coord
        .verify_independent_durability(&cluster, entry, &device.host_id, min_copies)
        .await
        .is_err()
    {
        return text_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "retained bytes could not be verified",
        );
    }
    Json(entry.clone()).into_response()
}

#[derive(Deserialize)]
struct ProtectionMatchQuery {
    path: Option<String>,
    digest: Option<String>,
    size: Option<i64>,
}

async fn handle_protection_match_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: &str,
    query: ProtectionMatchQuery,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let (Some(target_path), Some(target_digest_raw), Some(target_size)) =
        (query.path, query.digest, query.size)
    else {
        return text_error(
            StatusCode::BAD_REQUEST,
            "valid path, digest, and size are required",
        );
    };
    let target_digest = Digest(target_digest_raw);
    if !valid_path(&target_path) || !target_digest.valid() || target_size < 0 {
        return text_error(
            StatusCode::BAD_REQUEST,
            "valid path, digest, and size are required",
        );
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let min_copies = repo.config.min_independent_copies.max(1);
    let mut revisions: Vec<String> = repo
        .ledger
        .history
        .iter()
        .filter_map(|(rev, candidate)| {
            let manifest = candidate.manifest.as_ref()?;
            if candidate.path == target_path
                && candidate.protected_for_host(&device.host_id, min_copies, coord.cloud_external)
                && manifest.digest == target_digest
                && manifest.size == target_size
            {
                Some(rev.clone())
            } else {
                None
            }
        })
        .collect();
    if revisions.is_empty() {
        return text_error(
            StatusCode::CONFLICT,
            "no retained copy matches the exact local file bytes",
        );
    }
    revisions.sort();
    for rev in revisions {
        let entry = &repo.ledger.history[&rev];
        if coord
            .verify_independent_durability(&cluster, entry, &device.host_id, min_copies)
            .await
            .is_ok()
        {
            return Json(entry.clone()).into_response();
        }
    }
    text_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "retained bytes could not be verified",
    )
}

// --- Multi-repo management, invite, announce, and activity handlers ---

async fn handle_list_repos(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
) -> Response {
    let Some(device) = coord.authenticate(&headers, None).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let repos: Vec<RepoConfig> = cluster
        .repos
        .values()
        .filter(|r| device.can_access_repo(&r.config.id))
        .map(|r| r.config.clone())
        .collect();
    Json(repos).into_response()
}

async fn handle_create_repo(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    Json(req): Json<CreateRepoRequest>,
) -> Response {
    let Some(device) = coord.authenticate(&headers, None).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !device.can_write() && !device.is_admin() {
        return text_error(StatusCode::FORBIDDEN, "admin or write permission required");
    }
    match coord.ensure_repo(req).await {
        Ok(cfg) => Json(cfg).into_response(),
        Err(err) => text_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn handle_repo_invite(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<CreateInviteRequest>,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !device.can_write() && !device.is_admin() {
        return text_error(StatusCode::FORBIDDEN, "write or admin permission required");
    }
    match coord.create_invite(&repo_id, req).await {
        Ok(resp) => Json(resp).into_response(),
        Err(err) => text_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn handle_join(
    State(coord): State<Arc<Coordinator>>,
    Json(req): Json<JoinRequest>,
) -> Response {
    if !valid_device_id(&req.device_id) {
        return text_error(
            StatusCode::BAD_REQUEST,
            "deviceId must be 1-32 lowercase alphanumeric or hyphen chars",
        );
    }
    if !req.peer_url.is_empty() && !valid_endpoint_url(&req.peer_url) {
        return text_error(StatusCode::BAD_REQUEST, "invalid peer URL");
    }
    let now = Utc::now().timestamp();
    let peer_secret = coord.peer_secret.clone();
    let result = coord
        .mutate_cluster(|cluster| {
            let Some(invite) = cluster.invites.get_mut(&req.invite_code) else {
                bail!("invalid invite code");
            };
            if invite.repo_id != req.repo_id {
                bail!("invite code does not match repository");
            }
            if invite.expires_at < now || invite.uses >= invite.max_uses {
                bail!("invite code expired or exhausted");
            }
            let role = invite.role.clone();
            let repo_id = invite.repo_id.clone();
            invite.uses += 1;

            let Some(repo) = cluster.repos.get(&repo_id) else {
                bail!("repository not found");
            };
            let repo_cfg = repo.config.clone();
            let secret = random_id();
            let host_id = if req.host_id.trim().is_empty() {
                local_host_id()
            } else {
                req.host_id.trim().to_string()
            };
            let device = Device {
                id: req.device_id.clone(),
                secret: secret.clone(),
                peer: req.peer_url.clone(),
                write: matches!(role.as_str(), "write" | "admin"),
                principal: if req.principal.trim().is_empty() {
                    "member".into()
                } else {
                    req.principal.trim().to_string()
                },
                device_name: if req.device_name.trim().is_empty() {
                    req.device_id.clone()
                } else {
                    req.device_name.trim().to_string()
                },
                host_id,
                role: role.clone(),
                revoked: false,
                repos: vec![repo_id],
            };
            cluster.devices.insert(device.id.clone(), device);
            Ok(JoinResponse {
                device_id: req.device_id,
                secret,
                peer_secret,
                repo: repo_cfg,
                role,
            })
        })
        .await;

    match result {
        Ok(resp) => {
            coord.telemetry.record_event(
                &resp.repo.id,
                "join",
                "",
                &format!("{} joined as {}", resp.device_id, resp.role),
                0,
            );
            Json(resp).into_response()
        }
        Err(err) => text_error(StatusCode::FORBIDDEN, err.to_string()),
    }
}

async fn handle_repo_announce(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<AnnounceRequest>,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if device.peer.is_empty() {
        return text_error(StatusCode::BAD_REQUEST, "announcing peer must expose a peer URL");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(&repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let peer_client = Client::new(&device.peer, &coord.peer_secret);
    let mut verified_revs = Vec::new();
    for rev in req.revisions.into_iter().take(64) {
        let Some(entry) = repo.ledger.history.get(&rev) else {
            continue;
        };
        let Some(manifest) = &entry.manifest else {
            continue;
        };
        let mut ok = true;
        for chunk in &manifest.chunks {
            if peer_client
                .get_object(&format!("/v1/chunks/{}", chunk.digest), chunk)
                .await
                .is_err()
            {
                ok = false;
                break;
            }
        }
        if ok {
            verified_revs.push(rev);
        }
    }
    if verified_revs.is_empty() {
        return Json(serde_json::json!({ "verified": 0 })).into_response();
    }
    let placement = PeerPlacement {
        host_id: device.host_id.clone(),
        verified_at: Utc::now().timestamp(),
    };
    let dev_id = device.id.clone();
    let count = verified_revs.len();
    let _ = coord
        .mutate_cluster(|cluster| {
            if let Some(repo) = cluster.repos.get_mut(&repo_id) {
                for rev in &verified_revs {
                    if let Some(entry) = repo.ledger.history.get_mut(rev) {
                        entry.peers.insert(dev_id.clone(), placement.clone());
                        if let Some(head_entry) = repo.ledger.head.entries.get_mut(&entry.path) {
                            if head_entry.revision == *rev {
                                head_entry.peers.insert(dev_id.clone(), placement.clone());
                            }
                        }
                    }
                }
            }
            Ok(())
        })
        .await;
    Json(serde_json::json!({ "verified": count })).into_response()
}

async fn handle_repo_unannounce(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<AnnounceRequest>,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let dev_id = device.id.clone();
    let _ = coord
        .mutate_cluster(|cluster| {
            if let Some(repo) = cluster.repos.get_mut(&repo_id) {
                for rev in &req.revisions {
                    if let Some(entry) = repo.ledger.history.get_mut(rev) {
                        entry.peers.remove(&dev_id);
                        if let Some(head) = repo.ledger.head.entries.get_mut(&entry.path) {
                            if head.revision == *rev {
                                head.peers.remove(&dev_id);
                            }
                        }
                    }
                }
            }
            Ok(())
        })
        .await;
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_repo_availability(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    if coord.authenticate(&headers, Some(&repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(&repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let mut items = Vec::new();
    for entry in repo.ledger.head.entries.values() {
        let Some(manifest) = &entry.manifest else {
            continue;
        };
        let peers: Vec<String> = entry
            .peers
            .keys()
            .filter(|pid| {
                cluster
                    .devices
                    .get(*pid)
                    .map(|d| !d.revoked && !d.peer.is_empty())
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        items.push(RevisionAvailability {
            revision: entry.revision.clone(),
            path: entry.path.clone(),
            size: manifest.size,
            cloud: coord.cloud_external && entry.protected(),
            peers,
        });
    }
    Json(RepoAvailability {
        repo_id,
        sequence: repo.ledger.head.sequence,
        items,
    })
    .into_response()
}

async fn handle_repo_members(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    if coord.authenticate(&headers, Some(&repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let members: Vec<MemberView> = cluster
        .devices
        .values()
        .filter(|d| d.repos.is_empty() || d.repos.iter().any(|r| r == &repo_id))
        .map(|d| MemberView {
            id: d.id.clone(),
            principal: d.principal.clone(),
            device_name: if d.device_name.is_empty() {
                d.id.clone()
            } else {
                d.device_name.clone()
            },
            role: d.effective_role().to_string(),
            peer: d.peer.clone(),
            host_id: d.host_id.clone(),
            write: d.can_write(),
            revoked: d.revoked,
            last_seen: coord.telemetry.last_seen_of(&d.id),
        })
        .collect();
    Json(members).into_response()
}

async fn handle_repo_update_member(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, device_id)): AxumPath<(String, String)>,
    Json(req): Json<UpdateMemberRequest>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "admin or write permission required");
    }
    let res = coord
        .mutate_cluster(|cluster| {
            let Some(dev) = cluster.devices.get_mut(&device_id) else {
                bail!("device not found");
            };
            if let Some(role) = req.role {
                if !matches!(role.as_str(), "read" | "write" | "admin") {
                    bail!("invalid role");
                }
                dev.write = matches!(role.as_str(), "write" | "admin");
                dev.role = role;
            }
            if let Some(revoked) = req.revoked {
                dev.revoked = revoked;
            }
            if let Some(peer) = req.peer {
                if !peer.is_empty() && !valid_endpoint_url(&peer) {
                    bail!("invalid peer URL");
                }
                dev.peer = peer;
            }
            Ok(MemberView {
                id: dev.id.clone(),
                principal: dev.principal.clone(),
                device_name: dev.device_name.clone(),
                role: dev.effective_role().to_string(),
                peer: dev.peer.clone(),
                host_id: dev.host_id.clone(),
                write: dev.can_write(),
                revoked: dev.revoked,
                last_seen: coord.telemetry.last_seen_of(&dev.id),
            })
        })
        .await;
    match res {
        Ok(view) => Json(view).into_response(),
        Err(err) => text_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn handle_repo_delete_member(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, device_id)): AxumPath<(String, String)>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "admin or write permission required");
    }
    let _ = coord
        .mutate_cluster(|cluster| {
            cluster.devices.remove(&device_id);
            Ok(())
        })
        .await;
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_repo_activity(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    let Some(device) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(&repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let min_copies = repo.config.min_independent_copies.max(1);
    let mut total_files = 0usize;
    let mut protected_files = 0usize;
    let mut conflicts = 0usize;
    for entry in repo.ledger.head.entries.values() {
        if entry.manifest.is_none() {
            continue;
        }
        total_files += 1;
        if entry.conflict {
            conflicts += 1;
        }
        if entry.protected_for_host(&device.host_id, min_copies, coord.cloud_external) {
            protected_files += 1;
        }
    }
    let now = Utc::now().timestamp();
    let active_peers = cluster
        .devices
        .values()
        .filter(|d| !d.revoked && (now - coord.telemetry.last_seen_of(&d.id)) <= 60)
        .count();
    let activity = RepoActivity {
        repo_id: repo_id.clone(),
        sequence: repo.ledger.head.sequence,
        total_files,
        protected_files,
        conflicts,
        active_peers,
        bytes_served: coord.telemetry.bytes_served.load(Ordering::Relaxed),
        recent: coord.telemetry.recent_events(&repo_id),
    };
    Json(activity).into_response()
}

async fn handle_health(State(coord): State<Arc<Coordinator>>) -> Response {
    let repo_count = coord
        .read_cluster()
        .await
        .map(|c| c.repos.len())
        .unwrap_or(0);
    let uptime = (Utc::now().timestamp() - coord.telemetry.started_at).max(0) as u64;
    Json(HealthResponse {
        status: "ok".into(),
        protocol_version: 1,
        uptime_seconds: uptime,
        repo_count,
        cloud_configured: coord.cloud.is_some(),
        cloud_external: coord.cloud_external,
    })
    .into_response()
}

async fn handle_get_repo(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    if coord.authenticate(&headers, Some(&repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    match cluster.repos.get(&repo_id) {
        Some(repo) => Json(repo.config.clone()).into_response(),
        None => text_error(StatusCode::NOT_FOUND, "repository not found"),
    }
}

async fn handle_update_repo(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<UpdateRepoRequest>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "admin or write permission required");
    }
    let res = coord
        .mutate_cluster(|cluster| {
            let Some(repo) = cluster.repos.get_mut(&repo_id) else {
                bail!("repository not found");
            };
            if let Some(name) = req.name {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    repo.config.name = trimmed.to_string();
                }
            }
            if let Some(copies) = req.min_independent_copies {
                repo.config.min_independent_copies = copies.max(1);
            }
            Ok(repo.config.clone())
        })
        .await;
    match res {
        Ok(cfg) => Json(cfg).into_response(),
        Err(err) => text_error(StatusCode::NOT_FOUND, err.to_string()),
    }
}

async fn handle_list_repo_invites(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "admin or write permission required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let now = Utc::now().timestamp();
    let invites: Vec<InviteRecord> = cluster
        .invites
        .values()
        .filter(|inv| inv.repo_id == repo_id && inv.expires_at > now && inv.uses < inv.max_uses)
        .cloned()
        .collect();
    Json(invites).into_response()
}

async fn handle_revoke_repo_invite(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, code)): AxumPath<(String, String)>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "admin or write permission required");
    }
    let removed = coord
        .mutate_cluster(|cluster| {
            let matches = cluster
                .invites
                .get(&code)
                .map(|i| i.repo_id == repo_id)
                .unwrap_or(false);
            if matches {
                cluster.invites.remove(&code);
            }
            Ok(matches)
        })
        .await;
    match removed {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => text_error(StatusCode::NOT_FOUND, "invite not found"),
        Err(err) => text_error(StatusCode::SERVICE_UNAVAILABLE, err.to_string()),
    }
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    path: String,
}

async fn handle_repo_history(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Query(query): Query<HistoryQuery>,
) -> Response {
    if coord.authenticate(&headers, Some(&repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(&repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let mut entries: Vec<Entry> = repo
        .ledger
        .history
        .values()
        .filter(|e| query.path.is_empty() || e.path == query.path)
        .cloned()
        .collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.revision.cmp(&b.revision)));
    Json(RepoHistoryResponse {
        repo_id,
        sequence: repo.ledger.head.sequence,
        entries,
    })
    .into_response()
}
