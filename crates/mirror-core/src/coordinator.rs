use crate::http_util::{authorized, valid_loopback_url, Client, Device};
use crate::model::{
    hash_bytes, valid_path, validate_proposal, Change, Chunk, Digest, Entry, ObjectVersion,
    Proposal, Snapshot,
};
use crate::store::RetainedStore;
use anyhow::{bail, Result};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_postgres::NoTls;
use unicode_normalization::UnicodeNormalization;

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

pub struct Coordinator {
    db: Option<Arc<Mutex<tokio_postgres::Client>>>,
    pub devices: HashMap<String, Device>,
    pub peer_secret: String,
    pub cloud: Option<Arc<dyn RetainedStore>>,
    pub cloud_external: bool,
}

impl Coordinator {
    pub async fn open(
        dsn: &str,
        devices: Vec<Device>,
        peer_secret: String,
        cloud: Option<Arc<dyn RetainedStore>>,
        cloud_external: bool,
    ) -> Result<Arc<Self>> {
        if peer_secret.len() < 32 {
            bail!("peer secret must be at least 32 characters");
        }
        let mut device_map: HashMap<String, Device> = HashMap::new();
        for device in devices {
            if !valid_device_id(&device.id)
                || device.secret.len() < 32
                || device.secret == peer_secret
                || (!device.peer.is_empty() && !valid_loopback_url(&device.peer))
                || (device.write && device.peer.is_empty())
            {
                bail!("invalid device ID, secret, or peer URL");
            }
            for existing in device_map.values() {
                if existing.id == device.id || existing.secret == device.secret {
                    bail!("duplicate device ID or secret");
                }
            }
            device_map.insert(device.id.clone(), device);
        }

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
                CREATE TABLE IF NOT EXISTS mirror_collection (
                    singleton boolean PRIMARY KEY CHECK(singleton),
                    state jsonb NOT NULL
                );
                INSERT INTO mirror_collection
                VALUES (true, '{"head":{"sequence":0,"entries":{}},"history":{},"receipts":{}}')
                ON CONFLICT DO NOTHING;
                "#,
            )
            .await?;

        Ok(Arc::new(Self {
            db: Some(Arc::new(Mutex::new(client))),
            devices: device_map,
            peer_secret,
            cloud,
            cloud_external,
        }))
    }

    #[cfg(test)]
    pub(crate) fn for_unit_test(
        cloud: Option<Arc<dyn RetainedStore>>,
        cloud_external: bool,
    ) -> Self {
        Self {
            db: None,
            devices: HashMap::new(),
            peer_secret: "p".repeat(32),
            cloud,
            cloud_external,
        }
    }

    async fn read_ledger(&self) -> Result<Ledger> {
        let db = self
            .db
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("database unavailable"))?;
        let client = db.lock().await;
        let row = client
            .query_one(
                "SELECT state::text FROM mirror_collection WHERE singleton",
                &[],
            )
            .await?;
        let raw: String = row.get(0);
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/v1/snapshot", get(handle_snapshot))
            .route("/v1/projection", get(handle_projection))
            .route("/v1/files/{revision}", get(handle_projected_file))
            .route("/v1/commit", post(handle_commit))
            .route("/v1/objects/{revision}/{digest}", get(handle_object))
            .route("/v1/protection/{revision}", get(handle_protection))
            .route("/v1/protection-match", get(handle_protection_match))
            .layer(DefaultBodyLimit::max(32 << 20))
            .with_state(self)
    }

    fn authenticate(&self, headers: &HeaderMap) -> Option<Device> {
        for device in self.devices.values() {
            if authorized(headers, &device.secret) {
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
        cloud.verify(&hash_bytes(&catalog_bytes), catalog_ver).await?;
        for (digest, version) in &entry.cloud {
            cloud.verify(digest, version).await?;
        }
        Ok(())
    }

    async fn place(&self, device: &Device, entry: &mut Entry) -> Result<()> {
        let Some(manifest) = entry.manifest.clone() else {
            return Ok(());
        };
        let peer = Client::new(&device.peer, &self.peer_secret);
        let mut full = Sha256::new();
        let mut versions: BTreeMap<Digest, ObjectVersion> = BTreeMap::new();
        let mut cloud_err: Option<anyhow::Error> = None;

        for chunk in &manifest.chunks {
            let data = peer
                .get_object(&format!("/v1/chunks/{}", chunk.digest), chunk)
                .await
                .map_err(|e| anyhow::anyhow!("unverified origin placement: {}", e))?;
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

    async fn commit(&self, device: &Device, proposal: Proposal) -> Result<Receipt> {
        let body = serde_json::to_vec(&proposal)?;
        let key = format!("{}:{}", device.id, proposal.id);
        let state = self.read_ledger().await?;
        if let Some(receipt) = state.receipts.get(&key) {
            return replay(receipt, &body);
        }

        let mut staged = Vec::with_capacity(proposal.changes.len());
        for (index, change) in proposal.changes.iter().enumerate() {
            let mut entry = Entry {
                path: change.path.clone(),
                origin: device.id.clone(),
                manifest: change.manifest.clone(),
                revision: hash_bytes(format!("{}:{}", key, index).as_bytes()).0,
                cloud: BTreeMap::new(),
                cloud_catalog: None,
                conflict: false,
            };
            if entry.manifest.is_some() {
                self.place(device, &mut entry).await?;
            }
            staged.push(entry);
        }

        let db = self
            .db
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("database unavailable"))?;
        let mut client = db.lock().await;
        let tx = client.transaction().await?;
        let row = tx
            .query_one(
                "SELECT state::text FROM mirror_collection WHERE singleton FOR UPDATE",
                &[],
            )
            .await?;
        let raw: String = row.get(0);
        let mut state: Ledger = serde_json::from_str(&raw)?;
        if let Some(receipt) = state.receipts.get(&key) {
            return replay(receipt, &body);
        }
        let result = merge(&mut state, &device.id, &proposal.changes, staged)?;
        let receipt = Receipt {
            body_hash: hash_bytes(&body),
            result,
        };
        state.receipts.insert(key, receipt.clone());
        let encoded = serde_json::to_string(&state)?;
        tx.execute(
            "UPDATE mirror_collection SET state=$1::text::jsonb WHERE singleton",
            &[&encoded],
        )
        .await?;
        tx.commit().await?;
        Ok(receipt)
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
    // Ensure projection is initialized before mutating head.
    let _ = state.projected();
    let mut result = Vec::with_capacity(changes.len());
    for (change, mut entry) in changes.iter().zip(staged.into_iter()) {
        let current = state.head.entries.get(&change.path).cloned();
        let current_rev = current.as_ref().map(|e| e.revision.as_str()).unwrap_or("");
        if current_rev != change.base {
            if let (Some(curr), Some(inc_manifest)) = (&current, &entry.manifest) {
                if let Some(curr_manifest) = &curr.manifest {
                    if curr_manifest.equal_content(inc_manifest) {
                        if !curr.protected() && entry.protected() {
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
                        result.push(curr.clone());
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
                    bail!("case or normalization collision: {:?} and {:?}", previous, name);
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

async fn handle_snapshot(State(coord): State<Arc<Coordinator>>, headers: HeaderMap) -> Response {
    if coord.authenticate(&headers).is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    match coord.read_ledger().await {
        Ok(state) => Json(state.head).into_response(),
        Err(_) => text_error(StatusCode::SERVICE_UNAVAILABLE, "read collection failed"),
    }
}

async fn handle_projection(State(coord): State<Arc<Coordinator>>, headers: HeaderMap) -> Response {
    if coord.authenticate(&headers).is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let mut state = match coord.read_ledger().await {
        Ok(s) => s,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    if !coord.cloud_external {
        return text_error(
            StatusCode::CONFLICT,
            "File Provider requires a configured external provider",
        );
    }
    Json(state.projected().clone()).into_response()
}

async fn handle_projected_file(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(revision): AxumPath<String>,
) -> Response {
    if coord.authenticate(&headers).is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let state = match coord.read_ledger().await {
        Ok(s) => s,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(entry) = state.history.get(&revision) else {
        return text_error(StatusCode::CONFLICT, "exact protected revision required");
    };
    if !coord.cloud_external || coord.cloud.is_none() || !entry.protected() {
        return text_error(StatusCode::CONFLICT, "exact protected revision required");
    }
    if coord.verify_entry_protection(entry).await.is_err() {
        return text_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "retained bytes could not be verified",
        );
    }
    let cloud = coord.cloud.as_ref().unwrap();
    let manifest = entry.manifest.as_ref().unwrap();
    let mut assembled = Vec::with_capacity(manifest.size as usize);
    for chunk in &manifest.chunks {
        let Some(ver) = entry.cloud.get(&chunk.digest) else {
            return text_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "retained bytes could not be verified",
            );
        };
        match cloud.read(&chunk.digest, ver).await {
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

async fn handle_commit(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(device) = coord.authenticate(&headers) else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !device.write {
        return text_error(StatusCode::FORBIDDEN, "device cannot write");
    }
    let proposal: Proposal = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return text_error(StatusCode::BAD_REQUEST, "invalid proposal"),
    };
    if let Err(err) = validate_proposal(&proposal) {
        return text_error(StatusCode::BAD_REQUEST, err.to_string());
    }
    match tokio::time::timeout(Duration::from_secs(25), coord.commit(&device, proposal)).await {
        Ok(Ok(receipt)) => Json(receipt).into_response(),
        Ok(Err(err)) => text_error(StatusCode::CONFLICT, err.to_string()),
        Err(_) => text_error(StatusCode::CONFLICT, "commit timed out"),
    }
}

async fn handle_object(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((revision, digest_raw)): AxumPath<(String, String)>,
) -> Response {
    if coord.authenticate(&headers).is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let state = match coord.read_ledger().await {
        Ok(s) => s,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let digest = Digest(digest_raw);
    let Some(entry) = state.history.get(&revision) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(manifest) = &entry.manifest else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !digest.valid() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut found: Option<(usize, Chunk)> = None;
    for (pos, chunk) in manifest.chunks.iter().enumerate() {
        if chunk.digest == digest {
            found = Some((pos, chunk.clone()));
            break;
        }
    }
    let Some((index, target)) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let prefer_cloud = index % 2 == 1
        && entry
            .cloud
            .get(&digest)
            .map(|v| !v.version.is_empty())
            .unwrap_or(false);

    let fetch_peer = || async {
        let peer_url = coord
            .devices
            .get(&entry.origin)
            .map(|d| d.peer.as_str())
            .unwrap_or("");
        if peer_url.is_empty() {
            bail!("origin peer unavailable");
        }
        Client::new(peer_url, &coord.peer_secret)
            .get_object(&format!("/v1/chunks/{}", digest), &target)
            .await
    };
    let fetch_cloud = || async {
        let Some(cloud) = &coord.cloud else {
            bail!("no cloud store");
        };
        let Some(ver) = entry.cloud.get(&digest) else {
            bail!("no cloud version");
        };
        if ver.version.is_empty() {
            bail!("no cloud version");
        }
        cloud.read(&digest, ver).await
    };

    let (label, result) = if prefer_cloud {
        match fetch_cloud().await {
            Ok(data) => ("minio", Ok(data)),
            Err(_) => ("peer", fetch_peer().await),
        }
    } else {
        match fetch_peer().await {
            Ok(data) => ("peer", Ok(data)),
            Err(_) => ("minio", fetch_cloud().await),
        }
    };

    match result {
        Ok(data) if data.len() == target.size && hash_bytes(&data) == digest => {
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
        _ => text_error(StatusCode::SERVICE_UNAVAILABLE, "no verified copy available"),
    }
}

async fn handle_protection(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(revision): AxumPath<String>,
) -> Response {
    if coord.authenticate(&headers).is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    if !coord.cloud_external || coord.cloud.is_none() {
        return text_error(
            StatusCode::CONFLICT,
            "no independent provider is configured",
        );
    }
    let state = match coord.read_ledger().await {
        Ok(s) => s,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(entry) = state.history.get(&revision) else {
        return text_error(
            StatusCode::CONFLICT,
            "exact revision has no retained cloud placement",
        );
    };
    if !entry.protected() {
        return text_error(
            StatusCode::CONFLICT,
            "exact revision has no retained cloud placement",
        );
    }
    if coord.verify_entry_protection(entry).await.is_err() {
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

async fn handle_protection_match(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    Query(query): Query<ProtectionMatchQuery>,
) -> Response {
    if coord.authenticate(&headers).is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    if !coord.cloud_external || coord.cloud.is_none() {
        return text_error(
            StatusCode::CONFLICT,
            "no independent provider is configured",
        );
    }
    let Some(target_path) = query.path else {
        return text_error(
            StatusCode::BAD_REQUEST,
            "valid path, digest, and size are required",
        );
    };
    let Some(target_digest_raw) = query.digest else {
        return text_error(
            StatusCode::BAD_REQUEST,
            "valid path, digest, and size are required",
        );
    };
    let target_digest = Digest(target_digest_raw);
    let Some(target_size) = query.size else {
        return text_error(
            StatusCode::BAD_REQUEST,
            "valid path, digest, and size are required",
        );
    };
    if !valid_path(&target_path) || !target_digest.valid() || target_size < 0 {
        return text_error(
            StatusCode::BAD_REQUEST,
            "valid path, digest, and size are required",
        );
    }
    let state = match coord.read_ledger().await {
        Ok(s) => s,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let mut revisions: Vec<String> = state
        .history
        .iter()
        .filter_map(|(rev, candidate)| {
            let manifest = candidate.manifest.as_ref()?;
            if candidate.path == target_path
                && candidate.protected()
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
    let mut last_err = None;
    for rev in revisions {
        let entry = &state.history[&rev];
        match coord.verify_entry_protection(entry).await {
            Ok(()) => return Json(entry.clone()).into_response(),
            Err(e) => last_err = Some(e),
        }
    }
    if let Some(err) = last_err {
        tracing::warn!(path = %target_path, error = %err, "exact local content verification failed");
    }
    text_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "retained bytes could not be verified",
    )
}
