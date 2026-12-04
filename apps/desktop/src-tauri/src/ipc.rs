use crate::commands::{create_seed_mirror_inner, ShareFolderRequest};
use crate::{show_main_window, AppState};
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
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
) -> Response {
    let Some(app_state) = handle.try_state::<AppState>() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "app state unavailable").into_response();
    };
    if !authorized(&headers, &app_state.ipc_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let folder_name = extract_folder_name(&req.path);
    tracing::info!(action = %req.action, path = %req.path, "received Finder action");

    match req.action.as_str() {
        "create-seed" => {
            let min_copies = app_state
                .store
                .lock()
                .map(|g| g.state().settings.default_min_copies.max(1))
                .unwrap_or(1);
            match create_seed_mirror_inner(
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
                Ok(res) => {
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
                    StatusCode::OK.into_response()
                }
                Err(err) => {
                    tracing::error!(error = %err, path = %req.path, "Finder create-seed failed");
                    (StatusCode::INTERNAL_SERVER_ERROR, err).into_response()
                }
            }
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
            StatusCode::OK.into_response()
        }
        "disconnect" | "connect" => {
            let target = app_state
                .store
                .lock()
                .ok()
                .and_then(|g| g.find_group_by_path(&req.path));
            let Some(group) = target else {
                return (StatusCode::NOT_FOUND, "mirror not found for folder").into_response();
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
                return StatusCode::OK.into_response();
            }
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to update mirror state").into_response()
        }
        "destroy" => {
            let target = app_state
                .store
                .lock()
                .ok()
                .and_then(|g| g.find_group_by_path(&req.path));
            let Some(group) = target else {
                return (StatusCode::NOT_FOUND, "mirror not found for folder").into_response();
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
            StatusCode::OK.into_response()
        }
        _ => (StatusCode::BAD_REQUEST, "unknown action").into_response(),
    }
}

pub(crate) fn extract_folder_name(raw_path: &str) -> String {
    Path::new(raw_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mirror".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_clean_folder_basenames() {
        assert_eq!(extract_folder_name("/Users/alice/Projects/Photos"), "Photos");
        assert_eq!(extract_folder_name("/Users/alice/Projects/Photos/"), "Photos");
        assert_eq!(extract_folder_name("/"), "Mirror");
        assert_eq!(extract_folder_name(""), "Mirror");
    }

    #[test]
    fn finder_action_payload_serializes_camel_case() {
        let payload = FinderActionPayload {
            action: "create-mirror".into(),
            path: "/tmp/demo".into(),
            default_name: "demo".into(),
            group_id: "grp-1".into(),
            invite_key: "mm1:abc".into(),
        };
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["defaultName"], "demo");
        assert_eq!(v["groupId"], "grp-1");
        assert_eq!(v["inviteKey"], "mm1:abc");
    }
}
