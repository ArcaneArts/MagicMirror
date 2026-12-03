use crate::macos_setup;
use crate::state::{
    fetch_live_status, AppSettings, DashboardSnapshot, DesktopState, Membership, SyncGroup,
};
use crate::worker::{
    link_empty_dir_to_mount, register_macos_finder_domain, safe_delete_local_folder, sanitize_id,
    unregister_macos_finder_domain,
};
use crate::AppState;
use mirror_core::agent::random_id;
use mirror_core::api::CoordinatorClient;
use mirror_core::discovery::{scan_lan, LanBeacon};
use mirror_core::model::{
    CreateRepoRequest, Entry, InviteRecord, InviteToken, JoinRequest, MaterializeReport, MemberView,
    RepoAvailability, RepoHistoryResponse, Snapshot, UpdateMemberRequest,
};
use mirror_core::store::GcReport;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::State;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFolderRequest {
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub min_independent_copies: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFolderResponse {
    pub state: DesktopState,
    pub group: SyncGroup,
    pub read_invite_key: String,
    pub write_invite_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinRepositoryRequest {
    pub invite_key: String,
    pub mode: String,
    pub destination_path: String,
    #[serde(default)]
    pub custom_name: String,
    pub device_name: String,
    pub principal: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinRepositoryResponse {
    pub state: DesktopState,
    pub group: SyncGroup,
    pub finder_notice: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestroyMaterializeResponse {
    pub state: DesktopState,
    pub report: MaterializeReport,
}

fn local_api_client(state: &DesktopState) -> CoordinatorClient {
    crate::state::local_coordinator_client(&state.settings, &state.local_admin_secret)
}

async fn build_dashboard(
    app: &AppState,
    state: DesktopState,
    adv_url: String,
) -> DashboardSnapshot {
    let embedded_running = app.workers.is_coordinator_running().await;
    let advertise = app
        .workers
        .coordinator_advertise_url()
        .await
        .unwrap_or(adv_url);
    let active_workers = app.workers.active_worker_ids().await;
    let live = fetch_live_status(
        &state.settings,
        &state.local_admin_secret,
        embedded_running,
        advertise,
        active_workers,
        &state.groups,
    )
    .await;
    DashboardSnapshot { state, live }
}

pub(crate) async fn create_seed_mirror_inner(
    app: &AppState,
    request: ShareFolderRequest,
) -> Result<ShareFolderResponse, String> {
    let slug = sanitize_id(&request.name);
    let repo_id = format!("{}-{}", slug, &random_id()[..6]);
    let group_id = format!("grp-{}", repo_id);

    let (state_before, adv_url) = {
        let guard = app.store.lock().map_err(|e| e.to_string())?;
        (guard.state(), guard.effective_advertise_url())
    };
    let coord = app
        .workers
        .ensure_coordinator(&state_before, adv_url.clone())
        .await
        .map_err(|e| e.to_string())?;
    coord
        .ensure_repo(CreateRepoRequest {
            id: repo_id.clone(),
            name: request.name.clone(),
            min_independent_copies: request.min_independent_copies.max(1),
        })
        .await
        .map_err(|e| e.to_string())?;

    let mut backends = vec!["Local Peer".to_string()];
    if !state_before.settings.s3_bucket.is_empty() {
        backends.push("S3 / MinIO".to_string());
    }
    if !state_before.settings.gcs_bucket.is_empty() {
        backends.push("GCS".to_string());
    }

    let group = SyncGroup {
        id: group_id,
        name: request.name,
        root_path: request.root_path,
        mode: if request.mode.is_empty() {
            "full-sync".into()
        } else {
            request.mode
        },
        backends,
        min_independent_copies: request.min_independent_copies.max(1),
        enabled: true,
        repo_id: repo_id.clone(),
        remote_server: String::new(),
        device_id: format!("peer-{}", sanitize_id(&repo_id)),
        device_secret: random_id(),
        peer_secret: state_before.local_peer_secret.clone(),
        role: "admin".into(),
        finder_domain_id: String::new(),
        finder_mount_path: String::new(),
        disconnected: false,
    };

    let state = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        guard
            .upsert_group(group.clone())
            .map_err(|e| e.to_string())?
    };
    app.sync_bridge(&state);
    app.workers
        .reconcile(&state, adv_url.clone())
        .await
        .map_err(|e| e.to_string())?;

    let read_invite = app
        .workers
        .create_invite(&state, adv_url.clone(), &repo_id, "read")
        .await
        .map_err(|e| e.to_string())?;
    let write_invite = app
        .workers
        .create_invite(&state, adv_url, &repo_id, "write")
        .await
        .map_err(|e| e.to_string())?;

    Ok(ShareFolderResponse {
        state,
        group,
        read_invite_key: read_invite.key,
        write_invite_key: write_invite.key,
    })
}

#[tauri::command]
pub async fn get_dashboard(app: State<'_, AppState>) -> Result<DashboardSnapshot, String> {
    let (state, adv_url) = {
        let guard = app.store.lock().map_err(|e| e.to_string())?;
        (guard.state(), guard.effective_advertise_url())
    };
    Ok(build_dashboard(&app, state, adv_url).await)
}

#[tauri::command]
pub async fn set_paused(app: State<'_, AppState>, paused: bool) -> Result<DesktopState, String> {
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.set_paused(paused).map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    Ok(state)
}

#[tauri::command]
pub async fn disconnect_mirror(
    app: State<'_, AppState>,
    id: String,
) -> Result<DesktopState, String> {
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard
            .set_group_disconnected(&id, true)
            .map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    Ok(state)
}

#[tauri::command]
pub async fn connect_mirror(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard
            .set_group_disconnected(&id, false)
            .map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    Ok(state)
}

#[tauri::command]
pub async fn destroy_mirror_materialize(
    app: State<'_, AppState>,
    id: String,
) -> Result<DestroyMaterializeResponse, String> {
    let (state_before, group) = {
        let guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.state();
        let g = s
            .groups
            .iter()
            .find(|g| g.id == id)
            .cloned()
            .ok_or_else(|| "mirror not found".to_string())?;
        (s, g)
    };
    app.workers.stop_group_agent(&id).await;
    let report = app
        .workers
        .materialize_group(&state_before, &group)
        .await
        .map_err(|e| e.to_string())?;
    unregister_macos_finder_domain(&group.finder_domain_id);
    app.workers.remove_group_state_dir(&id);
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.remove_group(&id).map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    Ok(DestroyMaterializeResponse { state, report })
}

#[tauri::command]
pub async fn destroy_mirror_delete(
    app: State<'_, AppState>,
    id: String,
) -> Result<DesktopState, String> {
    // Disconnect FIRST so zero delete events or tombstones ever propagate to peers.
    let group = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let _ = guard.set_group_disconnected(&id, true);
        guard
            .state()
            .groups
            .into_iter()
            .find(|g| g.id == id)
            .ok_or_else(|| "mirror not found".to_string())?
    };
    app.workers.stop_group_agent(&id).await;
    unregister_macos_finder_domain(&group.finder_domain_id);
    app.workers.remove_group_state_dir(&id);
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.remove_group(&id).map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    if !group.root_path.is_empty() {
        safe_delete_local_folder(&group.root_path).map_err(|e| e.to_string())?;
    }
    Ok(state)
}

#[tauri::command]
pub fn upsert_membership(
    app: State<'_, AppState>,
    member: Membership,
) -> Result<DesktopState, String> {
    app.store
        .lock()
        .map_err(|e| e.to_string())?
        .upsert_membership(member)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_membership(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
    app.store
        .lock()
        .map_err(|e| e.to_string())?
        .remove_membership(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn upsert_group(
    app: State<'_, AppState>,
    group: SyncGroup,
) -> Result<DesktopState, String> {
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.upsert_group(group).map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    Ok(state)
}

#[tauri::command]
pub async fn remove_group(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
    app.workers.stop_group_agent(&id).await;
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.remove_group(&id).map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;
    Ok(state)
}

#[tauri::command]
pub async fn save_settings(
    app: State<'_, AppState>,
    settings: AppSettings,
) -> Result<DashboardSnapshot, String> {
    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard.save_settings(settings).map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url.clone()).await;
    Ok(build_dashboard(&app, state, adv_url).await)
}

#[tauri::command]
pub async fn share_folder(
    app: State<'_, AppState>,
    request: ShareFolderRequest,
) -> Result<ShareFolderResponse, String> {
    create_seed_mirror_inner(&app, request).await
}

#[tauri::command]
pub async fn create_repo_invite(
    app: State<'_, AppState>,
    repo_id: String,
    role: String,
) -> Result<String, String> {
    let (state, adv_url) = {
        let guard = app.store.lock().map_err(|e| e.to_string())?;
        (guard.state(), guard.effective_advertise_url())
    };
    let resp = app
        .workers
        .create_invite(&state, adv_url, &repo_id, &role)
        .await
        .map_err(|e| e.to_string())?;
    Ok(resp.key)
}

#[tauri::command]
pub async fn list_repo_invites(
    app: State<'_, AppState>,
    repo_id: String,
) -> Result<Vec<InviteRecord>, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .list_invites()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn revoke_repo_invite(
    app: State<'_, AppState>,
    repo_id: String,
    code: String,
) -> Result<(), String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .revoke_invite(&code)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_repo_availability(
    app: State<'_, AppState>,
    repo_id: String,
) -> Result<RepoAvailability, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .availability()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_repo_history(
    app: State<'_, AppState>,
    repo_id: String,
    path_filter: Option<String>,
) -> Result<RepoHistoryResponse, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .history(path_filter.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn restore_file_revision(
    app: State<'_, AppState>,
    repo_id: String,
    path: String,
    revision: String,
) -> Result<Entry, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .restore_revision(&path, &revision)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn resolve_conflict(
    app: State<'_, AppState>,
    repo_id: String,
    conflict_path: String,
    strategy: String,
) -> Result<Snapshot, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .resolve_conflict(&conflict_path, &strategy)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_chunk_gc(app: State<'_, AppState>) -> Result<GcReport, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    app.workers
        .run_chunk_gc(&state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn join_repository(
    app: State<'_, AppState>,
    request: JoinRepositoryRequest,
) -> Result<JoinRepositoryResponse, String> {
    let token = InviteToken::decode(&request.invite_key).map_err(|e| e.to_string())?;
    let host_id = {
        let guard = app.store.lock().map_err(|e| e.to_string())?;
        guard.state().host_id
    };
    let dev_id = format!(
        "{}-{}",
        sanitize_id(if request.device_name.is_empty() {
            "mac"
        } else {
            &request.device_name
        }),
        &random_id()[..4]
    );
    let join_resp = CoordinatorClient::new_pinned(&token.server, "", &token.cert_fingerprint)
        .map_err(|e| e.to_string())?
        .join(&JoinRequest {
            invite_code: token.invite_code,
            repo_id: token.repo_id.clone(),
            device_id: dev_id,
            device_name: request.device_name,
            principal: request.principal,
            host_id,
            peer_url: String::new(),
        })
        .await
        .map_err(|e| e.to_string())?;

    let display_name = if !request.custom_name.trim().is_empty() {
        request.custom_name.trim().to_string()
    } else if !request.destination_path.trim().is_empty() {
        Path::new(request.destination_path.trim())
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| join_resp.repo.name.clone())
    } else {
        join_resp.repo.name.clone()
    };

    let mut finder_domain_id = String::new();
    let mut finder_mount_path = String::new();
    let mut finder_notice = None;
    if request.mode == "on-demand" {
        match register_macos_finder_domain(
            &token.server,
            &join_resp.secret,
            &join_resp.repo.id,
            &display_name,
            join_resp.role != "read",
        ) {
            Ok((uuid, mount)) => {
                finder_domain_id = uuid;
                finder_mount_path = mount.clone();
                if !request.destination_path.is_empty() && !mount.is_empty() {
                    link_empty_dir_to_mount(&request.destination_path, &mount);
                }
                finder_notice = Some(format!(
                    "Mounted \"{}\" in Finder with on-demand cloud placeholders.",
                    display_name
                ));
            }
            Err(err) => {
                finder_notice = Some(format!(
                    "Joined \"{}\". Install Magic Mirror.app in ~/Applications for Finder cloud icons ({}).",
                    display_name, err
                ));
            }
        }
    }

    let group = SyncGroup {
        id: format!("grp-joined-{}-{}", join_resp.repo.id, &random_id()[..4]),
        name: display_name,
        root_path: request.destination_path,
        mode: request.mode,
        backends: vec![token.server.clone()],
        min_independent_copies: join_resp.repo.min_independent_copies.max(1),
        enabled: true,
        repo_id: join_resp.repo.id,
        remote_server: token.server,
        device_id: join_resp.device_id,
        device_secret: join_resp.secret,
        peer_secret: join_resp.peer_secret,
        role: join_resp.role,
        finder_domain_id,
        finder_mount_path,
        disconnected: false,
    };

    let (state, adv_url) = {
        let mut guard = app.store.lock().map_err(|e| e.to_string())?;
        let s = guard
            .upsert_group(group.clone())
            .map_err(|e| e.to_string())?;
        (s, guard.effective_advertise_url())
    };
    app.sync_bridge(&state);
    let _ = app.workers.reconcile(&state, adv_url).await;

    Ok(JoinRepositoryResponse {
        state,
        group,
        finder_notice,
    })
}

#[tauri::command]
pub async fn list_live_members(
    app: State<'_, AppState>,
    repo_id: String,
) -> Result<Vec<MemberView>, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .list_members()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_live_member(
    app: State<'_, AppState>,
    repo_id: String,
    device_id: String,
    role: Option<String>,
    revoked: Option<bool>,
) -> Result<MemberView, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    local_api_client(&state)
        .repo(&repo_id)
        .update_member(
            &device_id,
            &UpdateMemberRequest {
                role,
                revoked,
                peer: None,
            },
        )
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn discover_lan_peers() -> Result<Vec<LanBeacon>, String> {
    scan_lan(std::time::Duration::from_secs(2))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_extension_health() -> Result<macos_setup::ExtensionHealth, String> {
    tokio::task::spawn_blocking(macos_setup::check_extension_health)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn setup_macos_extensions(
    app: State<'_, AppState>,
) -> Result<macos_setup::ExtensionHealth, String> {
    let health = tokio::task::spawn_blocking(macos_setup::setup_extensions)
        .await
        .map_err(|e| e.to_string())?;
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    app.sync_bridge(&state);
    Ok(health)
}

#[tauri::command]
pub async fn open_extension_settings() -> Result<(), String> {
    tokio::task::spawn_blocking(macos_setup::open_extension_settings)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn pick_folder() -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose folder with prompt "Choose a folder")"#,
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Ok(None);
        }
        let path = String::from_utf8_lossy(&output.stdout)
            .trim()
            .trim_end_matches('/')
            .to_string();
        Ok(if path.is_empty() { None } else { Some(path) })
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(None)
    }
}
