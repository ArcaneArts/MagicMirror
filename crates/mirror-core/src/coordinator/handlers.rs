use super::merge::valid_device_id;
use super::types::DEFAULT_REPO_ID;
use super::Coordinator;
use crate::agent::random_id;
use crate::http_util::{local_host_id, valid_endpoint_url, Client, Device};
use crate::model::{
    hash_bytes, sign_chunk_grant, valid_path, validate_proposal, AnnounceRequest,
    ChunkSourcesResponse, CreateInviteRequest, CreateRepoRequest, Digest, Entry, HealthResponse,
    InviteRecord, JoinRequest, JoinResponse, MemberView, PeerPlacement, Proposal, RepoActivity,
    RepoAvailability, RepoConfig, RepoHistoryResponse, ResolveConflictRequest,
    RestoreRevisionRequest, RevisionAvailability, UpdateMemberRequest, UpdateRepoRequest,
};
use anyhow::bail;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use std::convert::Infallible;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

pub(crate) fn build_router(coord: Arc<Coordinator>) -> Router {
    Router::new()
        // Legacy v1 default-repo routes (100% backward compatible)
        .route("/v1/snapshot", get(handle_default_snapshot))
        .route("/v1/projection", get(handle_default_projection))
        .route("/v1/files/{revision}", get(handle_default_projected_file))
        .route("/v1/commit", post(handle_default_commit))
        .route("/v1/objects/{revision}/{digest}", get(handle_default_object))
        .route(
            "/v1/chunk-sources/{revision}",
            get(handle_default_chunk_sources),
        )
        .route("/v1/protection/{revision}", get(handle_default_protection))
        .route("/v1/protection-match", get(handle_default_protection_match))
        .route("/v1/events", get(handle_default_events))
        // Health & multi-repo + invite & management routes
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
            "/v1/repos/{repo_id}/chunk-sources/{revision}",
            get(handle_repo_chunk_sources),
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
            delete(handle_revoke_repo_invite),
        )
        .route("/v1/repos/{repo_id}/members", get(handle_repo_members))
        .route(
            "/v1/repos/{repo_id}/members/{device_id}",
            patch(handle_repo_update_member).delete(handle_repo_delete_member),
        )
        .route("/v1/repos/{repo_id}/activity", get(handle_repo_activity))
        .route("/v1/repos/{repo_id}/history", get(handle_repo_history))
        .route("/v1/repos/{repo_id}/restore", post(handle_repo_restore))
        .route(
            "/v1/repos/{repo_id}/conflicts/resolve",
            post(handle_repo_resolve_conflict),
        )
        .route("/v1/repos/{repo_id}/events", get(handle_repo_events))
        .layer(DefaultBodyLimit::max(32 << 20))
        .with_state(coord)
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

async fn handle_default_events(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
) -> Response {
    handle_events_inner(coord, headers, DEFAULT_REPO_ID.to_string()).await
}

async fn handle_repo_events(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Response {
    handle_events_inner(coord, headers, repo_id).await
}

async fn handle_events_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: String,
) -> Response {
    if coord.authenticate(&headers, Some(&repo_id)).await.is_none() {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    }
    let rx = coord.subscribe_events();
    let stream = BroadcastStream::new(rx).filter_map(move |msg| {
        let target_repo = repo_id.clone();
        match msg {
            Ok(evt) if evt.repo_id == target_repo => {
                let data = serde_json::to_string(&evt).unwrap_or_default();
                Some(Ok::<Event, Infallible>(
                    Event::default().event(evt.kind).data(data),
                ))
            }
            _ => None,
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn handle_default_chunk_sources(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(revision): AxumPath<String>,
) -> Response {
    handle_chunk_sources_inner(coord, headers, DEFAULT_REPO_ID.to_string(), revision).await
}

async fn handle_repo_chunk_sources(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath((repo_id, revision)): AxumPath<(String, String)>,
) -> Response {
    handle_chunk_sources_inner(coord, headers, repo_id, revision).await
}

async fn handle_chunk_sources_inner(
    coord: Arc<Coordinator>,
    headers: HeaderMap,
    repo_id: String,
    revision: String,
) -> Response {
    let Some(requester) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !Digest(revision.clone()).valid() {
        return text_error(StatusCode::BAD_REQUEST, "invalid revision");
    }
    let cluster = match coord.read_cluster().await {
        Ok(c) => c,
        Err(_) => return text_error(StatusCode::SERVICE_UNAVAILABLE, "catalog unavailable"),
    };
    let Some(repo) = cluster.repos.get(&repo_id) else {
        return text_error(StatusCode::NOT_FOUND, "repository not found");
    };
    let entry = repo
        .ledger
        .history
        .get(&revision)
        .or_else(|| {
            repo.ledger
                .head
                .entries
                .values()
                .find(|e| e.revision == revision)
        });
    let Some(entry) = entry else {
        return text_error(StatusCode::NOT_FOUND, "revision not found");
    };
    let Some(manifest) = &entry.manifest else {
        return text_error(StatusCode::NOT_FOUND, "revision has no manifest");
    };

    let mut peer_ids: Vec<String> = entry.peers.keys().cloned().collect();
    if !entry.origin.is_empty() && !peer_ids.contains(&entry.origin) {
        peer_ids.push(entry.origin.clone());
    }
    let now = Utc::now().timestamp();
    peer_ids.sort_by_key(|pid| {
        let seen = coord.telemetry.last_seen_of(pid);
        let online = if now - seen <= 60 { 0u8 } else { 1u8 };
        (online, std::cmp::Reverse(seen))
    });

    let mut peers = Vec::new();
    for pid in peer_ids {
        if pid == requester.id {
            continue;
        }
        if let Some(dev) = cluster.devices.get(&pid) {
            if !dev.revoked && !dev.peer.is_empty() && !peers.contains(&dev.peer) {
                peers.push(dev.peer.clone());
            }
        }
    }

    let expires_at = now + 120;
    let mut grants = std::collections::BTreeMap::new();
    if !peers.is_empty() {
        for chunk in &manifest.chunks {
            grants.insert(
                chunk.digest.clone(),
                sign_chunk_grant(&coord.peer_secret, &chunk.digest, expires_at),
            );
        }
    }

    Json(ChunkSourcesResponse {
        revision,
        peers,
        expires_at,
        grants,
    })
    .into_response()
}

async fn handle_repo_restore(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<RestoreRevisionRequest>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "write or admin permission required");
    }
    if !valid_path(&req.path) || !Digest(req.revision.clone()).valid() {
        return text_error(StatusCode::BAD_REQUEST, "invalid path or revision");
    }

    let res = coord
        .mutate_cluster(|cluster| {
            let Some(repo) = cluster.repos.get_mut(&repo_id) else {
                bail!("repository not found");
            };
            let Some(source) = repo.ledger.history.get(&req.revision).cloned() else {
                bail!("revision not found in history");
            };
            if source.manifest.is_none() {
                bail!("cannot restore a deleted revision");
            }
            let new_rev = hash_bytes(
                format!("restore:{}:{}:{}", repo_id, req.path, random_id()).as_bytes(),
            )
            .0;
            let restored = Entry {
                path: req.path.clone(),
                revision: new_rev.clone(),
                manifest: source.manifest,
                origin: caller.id.clone(),
                cloud: source.cloud,
                cloud_catalog: source.cloud_catalog,
                peers: source.peers,
                conflict: false,
            };
            let _ = repo.ledger.projected();
            repo.ledger
                .head
                .entries
                .insert(req.path.clone(), restored.clone());
            if restored.protected() {
                repo.ledger
                    .projection
                    .as_mut()
                    .unwrap()
                    .entries
                    .insert(req.path.clone(), restored.clone());
            }
            repo.ledger.history.insert(new_rev, restored.clone());
            repo.ledger.head.sequence += 1;
            repo.ledger.projection.as_mut().unwrap().sequence = repo.ledger.head.sequence;
            Ok((restored, repo.ledger.head.sequence))
        })
        .await;

    match res {
        Ok((entry, seq)) => {
            let size = entry.manifest.as_ref().map(|m| m.size).unwrap_or(0);
            coord.telemetry.record_event(
                &repo_id,
                "restore",
                &entry.path,
                &format!("restored by {}", caller.id),
                size,
            );
            coord
                .telemetry
                .publish_event(&repo_id, seq, "restore", &entry.path);
            Json(entry).into_response()
        }
        Err(err) => text_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn handle_repo_resolve_conflict(
    State(coord): State<Arc<Coordinator>>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<ResolveConflictRequest>,
) -> Response {
    let Some(caller) = coord.authenticate(&headers, Some(&repo_id)).await else {
        return text_error(StatusCode::UNAUTHORIZED, "device authentication required");
    };
    if !caller.is_admin() && !caller.can_write() {
        return text_error(StatusCode::FORBIDDEN, "write or admin permission required");
    }
    if !matches!(req.strategy.as_str(), "keep-main" | "keep-conflict") {
        return text_error(
            StatusCode::BAD_REQUEST,
            "strategy must be keep-main or keep-conflict",
        );
    }
    let Some((base_path, _)) = req.conflict_path.split_once(".conflict-") else {
        return text_error(StatusCode::BAD_REQUEST, "path is not a conflict copy");
    };
    let base_path = base_path.to_string();
    if !valid_path(&base_path) || !valid_path(&req.conflict_path) {
        return text_error(StatusCode::BAD_REQUEST, "invalid conflict path");
    }

    let res = coord
        .mutate_cluster(|cluster| {
            let Some(repo) = cluster.repos.get_mut(&repo_id) else {
                bail!("repository not found");
            };
            let Some(conflict_entry) = repo.ledger.head.entries.get(&req.conflict_path).cloned()
            else {
                bail!("conflict copy not found");
            };
            if conflict_entry.manifest.is_none() {
                bail!("conflict copy already deleted");
            }
            let _ = repo.ledger.projected();

            if req.strategy == "keep-conflict" {
                let promoted_rev = hash_bytes(
                    format!("resolve-promote:{}:{}:{}", repo_id, base_path, random_id()).as_bytes(),
                )
                .0;
                let promoted = Entry {
                    path: base_path.clone(),
                    revision: promoted_rev.clone(),
                    manifest: conflict_entry.manifest,
                    origin: caller.id.clone(),
                    cloud: conflict_entry.cloud,
                    cloud_catalog: conflict_entry.cloud_catalog,
                    peers: conflict_entry.peers,
                    conflict: false,
                };
                repo.ledger
                    .head
                    .entries
                    .insert(base_path.clone(), promoted.clone());
                if promoted.protected() {
                    repo.ledger
                        .projection
                        .as_mut()
                        .unwrap()
                        .entries
                        .insert(base_path.clone(), promoted.clone());
                }
                repo.ledger.history.insert(promoted_rev, promoted);
            }

            let del_rev = hash_bytes(
                format!(
                    "resolve-del:{}:{}:{}",
                    repo_id,
                    req.conflict_path,
                    random_id()
                )
                .as_bytes(),
            )
            .0;
            let tombstone = Entry {
                path: req.conflict_path.clone(),
                revision: del_rev.clone(),
                manifest: None,
                origin: caller.id.clone(),
                cloud: Default::default(),
                cloud_catalog: None,
                peers: Default::default(),
                conflict: false,
            };
            repo.ledger
                .head
                .entries
                .insert(req.conflict_path.clone(), tombstone.clone());
            repo.ledger
                .projection
                .as_mut()
                .unwrap()
                .entries
                .insert(req.conflict_path.clone(), tombstone.clone());
            repo.ledger.history.insert(del_rev, tombstone);

            repo.ledger.head.sequence += 1;
            repo.ledger.projection.as_mut().unwrap().sequence = repo.ledger.head.sequence;
            Ok((repo.ledger.head.clone(), repo.ledger.head.sequence))
        })
        .await;

    match res {
        Ok((snapshot, seq)) => {
            coord.telemetry.record_event(
                &repo_id,
                "resolve",
                &base_path,
                &format!("conflict resolved ({}) by {}", req.strategy, caller.id),
                0,
            );
            coord
                .telemetry
                .publish_event(&repo_id, seq, "resolve", &base_path);
            Json(snapshot).into_response()
        }
        Err(err) => text_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}
