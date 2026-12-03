pub mod macos_setup;
pub mod state;
pub mod worker;

use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use mirror_core::agent::random_id;
use mirror_core::discovery::{scan_lan, LanBeacon};
use mirror_core::http_util::{authorized, Client};
use mirror_core::model::{
    CreateRepoRequest, InviteToken, JoinRequest, JoinResponse, MaterializeReport, MemberView,
    UpdateMemberRequest,
};
use serde::{Deserialize, Serialize};
use state::{
    fetch_live_status, write_tray_bridge, AppSettings, DashboardSnapshot, DesktopState, Membership,
    StateStore, SyncGroup,
};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tokio::net::TcpListener;
use worker::{
    link_empty_dir_to_mount, register_macos_finder_domain, safe_delete_local_folder, sanitize_id,
    unregister_macos_finder_domain, WorkerManager,
};

struct AppState {
    store: Mutex<StateStore>,
    workers: Arc<WorkerManager>,
    ipc_url: Mutex<String>,
    ipc_token: String,
}

impl AppState {
    fn sync_bridge(&self, state: &DesktopState) {
        if let Ok(url) = self.ipc_url.lock() {
            if !url.is_empty() {
                write_tray_bridge(&url, &self.ipc_token, state);
            }
        }
    }
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            show_main_window(app);
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShareFolderRequest {
    name: String,
    root_path: String,
    mode: String,
    min_independent_copies: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareFolderResponse {
    state: DesktopState,
    group: SyncGroup,
    read_invite_key: String,
    write_invite_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JoinRepositoryRequest {
    invite_key: String,
    mode: String,
    destination_path: String,
    #[serde(default)]
    custom_name: String,
    device_name: String,
    principal: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JoinRepositoryResponse {
    state: DesktopState,
    group: SyncGroup,
    finder_notice: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DestroyMaterializeResponse {
    state: DesktopState,
    report: MaterializeReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinderActionPayload {
    action: String,
    path: String,
    #[serde(default)]
    default_name: String,
    #[serde(default)]
    group_id: String,
    #[serde(default)]
    invite_key: String,
}

#[tauri::command]
async fn get_dashboard(app: State<'_, AppState>) -> Result<DashboardSnapshot, String> {
    let (state, adv_url) = {
        let guard = app.store.lock().map_err(|e| e.to_string())?;
        (guard.state(), guard.effective_advertise_url())
    };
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
    Ok(DashboardSnapshot { state, live })
}

#[tauri::command]
async fn set_paused(app: State<'_, AppState>, paused: bool) -> Result<DesktopState, String> {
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
async fn disconnect_mirror(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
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
async fn connect_mirror(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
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
async fn destroy_mirror_materialize(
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
async fn destroy_mirror_delete(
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
fn upsert_membership(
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
fn remove_membership(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
    app.store
        .lock()
        .map_err(|e| e.to_string())?
        .remove_membership(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn upsert_group(app: State<'_, AppState>, group: SyncGroup) -> Result<DesktopState, String> {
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
async fn remove_group(app: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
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
async fn save_settings(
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
    Ok(DashboardSnapshot { state, live })
}

async fn create_seed_mirror_inner(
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
async fn share_folder(
    app: State<'_, AppState>,
    request: ShareFolderRequest,
) -> Result<ShareFolderResponse, String> {
    create_seed_mirror_inner(&app, request).await
}

#[tauri::command]
async fn create_repo_invite(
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
async fn join_repository(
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
    let join_resp: JoinResponse = Client::new(&token.server, "")
        .post_json(
            "/v1/join",
            &JoinRequest {
                invite_code: token.invite_code,
                repo_id: token.repo_id.clone(),
                device_id: dev_id,
                device_name: request.device_name,
                principal: request.principal,
                host_id,
                peer_url: String::new(),
            },
        )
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
async fn list_live_members(
    app: State<'_, AppState>,
    repo_id: String,
) -> Result<Vec<MemberView>, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    let url = format!("http://127.0.0.1:{}", state.settings.coordinator_port);
    let client = Client::new(&url, &state.local_admin_secret);
    client
        .get_json(&format!("/v1/repos/{}/members", repo_id))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_live_member(
    app: State<'_, AppState>,
    repo_id: String,
    device_id: String,
    role: Option<String>,
    revoked: Option<bool>,
) -> Result<MemberView, String> {
    let state = app.store.lock().map_err(|e| e.to_string())?.state();
    let url = format!("http://127.0.0.1:{}", state.settings.coordinator_port);
    let client = Client::new(&url, &state.local_admin_secret);
    client
        .patch_json(
            &format!("/v1/repos/{}/members/{}", repo_id, device_id),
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
async fn discover_lan_peers() -> Result<Vec<LanBeacon>, String> {
    scan_lan(std::time::Duration::from_secs(2))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_extension_health() -> Result<macos_setup::ExtensionHealth, String> {
    tokio::task::spawn_blocking(macos_setup::check_extension_health)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn setup_macos_extensions(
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
async fn open_extension_settings() -> Result<(), String> {
    tokio::task::spawn_blocking(macos_setup::open_extension_settings)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn pick_folder() -> Result<Option<String>, String> {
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

#[derive(Deserialize)]
struct TrayActionRequest {
    action: String,
    path: String,
}

async fn handle_tray_ipc_action(
    AxumState(handle): AxumState<AppHandle>,
    headers: HeaderMap,
    Json(req): Json<TrayActionRequest>,
) -> StatusCode {
    let Some(app_state) = handle.try_state::<AppState>() else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    if !authorized(&headers, &app_state.ipc_token) {
        return StatusCode::UNAUTHORIZED;
    }
    let folder_name = Path::new(&req.path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Mirror".into());

    match req.action.as_str() {
        "create-seed" => {
            let min_copies = app_state
                .store
                .lock()
                .map(|g| g.state().settings.default_min_copies.max(1))
                .unwrap_or(1);
            if let Ok(res) = create_seed_mirror_inner(
                &app_state,
                ShareFolderRequest {
                    name: folder_name.clone(),
                    root_path: req.path.clone(),
                    mode: "full-sync".into(),
                    min_independent_copies: min_copies,
                },
            )
            .await
            {
                show_main_window(&handle);
                let _ = handle.emit(
                    "finder-action",
                    FinderActionPayload {
                        action: "seed-created".into(),
                        path: req.path,
                        default_name: folder_name,
                        group_id: res.group.id,
                        invite_key: res.read_invite_key,
                    },
                );
                return StatusCode::OK;
            }
            StatusCode::INTERNAL_SERVER_ERROR
        }
        "create-mirror" => {
            show_main_window(&handle);
            let _ = handle.emit(
                "finder-action",
                FinderActionPayload {
                    action: "create-mirror".into(),
                    path: req.path,
                    default_name: folder_name,
                    group_id: String::new(),
                    invite_key: String::new(),
                },
            );
            StatusCode::OK
        }
        "disconnect" | "connect" => {
            let target = app_state
                .store
                .lock()
                .ok()
                .and_then(|g| g.find_group_by_path(&req.path));
            let Some(group) = target else {
                return StatusCode::NOT_FOUND;
            };
            let disconnect = req.action == "disconnect";
            let updated = app_state.store.lock().ok().and_then(|mut g| {
                let s = g.set_group_disconnected(&group.id, disconnect).ok()?;
                Some((s, g.effective_advertise_url()))
            });
            if let Some((state, adv)) = updated {
                app_state.sync_bridge(&state);
                let _ = app_state.workers.reconcile(&state, adv).await;
                let _ = handle.emit(
                    "finder-action",
                    FinderActionPayload {
                        action: req.action,
                        path: req.path,
                        default_name: group.name,
                        group_id: group.id,
                        invite_key: String::new(),
                    },
                );
                return StatusCode::OK;
            }
            StatusCode::INTERNAL_SERVER_ERROR
        }
        "destroy" => {
            let target = app_state
                .store
                .lock()
                .ok()
                .and_then(|g| g.find_group_by_path(&req.path));
            let Some(group) = target else {
                return StatusCode::NOT_FOUND;
            };
            show_main_window(&handle);
            let _ = handle.emit(
                "finder-action",
                FinderActionPayload {
                    action: "destroy".into(),
                    path: req.path,
                    default_name: group.name,
                    group_id: group.id,
                    invite_key: String::new(),
                },
            );
            StatusCode::OK
        }
        _ => StatusCode::BAD_REQUEST,
    }
}

pub fn run() {
    tracing_subscriber::fmt().with_target(false).init();
    let store = StateStore::open(StateStore::default_path()).expect("open desktop state");
    let initial_state = store.state();
    let initial_adv = store.effective_advertise_url();
    let workers = Arc::new(WorkerManager::new(StateStore::default_dir()));
    let ipc_token = random_id();

    let boot_workers = workers.clone();
    let boot_ipc_token = ipc_token.clone();
    tauri::Builder::default()
        .manage(AppState {
            store: Mutex::new(store),
            workers,
            ipc_url: Mutex::new(String::new()),
            ipc_token,
        })
        .setup(move |app| {
            let show_item =
                MenuItem::with_id(app, "toggle", "Show / Hide Magic Mirror", true, None::<&str>)?;
            let pause_item =
                MenuItem::with_id(app, "pause", "Toggle Pause Sync", true, None::<&str>)?;
            let quit_item =
                MenuItem::with_id(app, "quit", "Quit Magic Mirror", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &pause_item, &quit_item])?;

            let tray_bytes = include_bytes!("../icons/tray.png");
            let tray_image = Image::from_bytes(tray_bytes)?;

            #[cfg(target_os = "macos")]
            let builder = TrayIconBuilder::with_id("magic-mirror-tray").icon_templated(tray_image);
            #[cfg(not(target_os = "macos"))]
            let builder = TrayIconBuilder::with_id("magic-mirror-tray").icon(tray_image);

            builder
                .tooltip("Magic Mirror")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "toggle" => toggle_main_window(app),
                    "pause" => {
                        if let Some(state) = app.try_state::<AppState>() {
                            if let Ok(mut guard) = state.store.lock() {
                                let next = !guard.state().paused;
                                if let Ok(updated) = guard.set_paused(next) {
                                    let adv = guard.effective_advertise_url();
                                    state.sync_bridge(&updated);
                                    let workers = state.workers.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let _ = workers.reconcile(&updated, adv).await;
                                    });
                                }
                            }
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            let app_handle = app.handle().clone();
            let start_minimized = initial_state.settings.start_minimized_to_tray;
            let state_for_bridge = initial_state.clone();
            tauri::async_runtime::spawn(async move {
                // Ensure macOS Finder Sync & File Provider extensions and App Group dir are ready.
                let _ = tokio::task::spawn_blocking(macos_setup::setup_extensions).await;

                // Bind loopback Tray IPC server for Finder Sync right-click actions.
                if let Ok(listener) = TcpListener::bind("127.0.0.1:0").await {
                    if let Ok(addr) = listener.local_addr() {
                        let url = format!("http://{}/tray/action", addr);
                        if let Some(st) = app_handle.try_state::<AppState>() {
                            if let Ok(mut u) = st.ipc_url.lock() {
                                *u = url.clone();
                            }
                        }
                        write_tray_bridge(&url, &boot_ipc_token, &state_for_bridge);
                        let ipc_router = Router::new()
                            .route("/tray/action", post(handle_tray_ipc_action))
                            .with_state(app_handle.clone());
                        tokio::spawn(async move {
                            let _ = axum::serve(listener, ipc_router).await;
                        });
                    }
                }
                let _ = boot_workers.reconcile(&initial_state, initial_adv).await;
            });

            if start_minimized {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_dashboard,
            set_paused,
            disconnect_mirror,
            connect_mirror,
            destroy_mirror_materialize,
            destroy_mirror_delete,
            upsert_membership,
            remove_membership,
            upsert_group,
            remove_group,
            save_settings,
            share_folder,
            create_repo_invite,
            join_repository,
            list_live_members,
            update_live_member,
            discover_lan_peers,
            pick_folder,
            get_extension_health,
            setup_macos_extensions,
            open_extension_settings
        ])
        .run(tauri::generate_context!())
        .expect("error while running Magic Mirror desktop application");
}
