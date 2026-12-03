use crate::commands::{create_seed_mirror_inner, ShareFolderRequest};
use crate::{show_main_window, AppState};
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use mirror_core::http_util::authorized;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinderActionPayload {
    pub action: String,
    pub path: String,
    #[serde(default)]
    pub default_name: String,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub invite_key: String,
}

#[derive(Deserialize)]
struct TrayActionRequest {
    action: String,
    path: String,
}

pub fn build_ipc_router(handle: AppHandle) -> Router {
    Router::new()
        .route("/tray/action", post(handle_tray_ipc_action))
        .with_state(handle)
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
