pub mod commands;
pub mod ipc;
pub mod macos_setup;
pub mod state;
pub mod tray;
pub mod worker;

use mirror_core::agent::random_id;
use state::{write_tray_bridge, DesktopState, StateStore};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, WindowEvent};
use tokio::net::TcpListener;
use worker::WorkerManager;

pub struct AppState {
    pub store: Mutex<StateStore>,
    pub workers: Arc<WorkerManager>,
    pub ipc_url: Mutex<String>,
    pub ipc_token: String,
}

impl AppState {
    pub fn sync_bridge(&self, state: &DesktopState) {
        if let Ok(url) = self.ipc_url.lock() {
            if !url.is_empty() {
                write_tray_bridge(&url, &self.ipc_token, state);
            }
        }
    }
}

pub(crate) fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub(crate) fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            show_main_window(app);
        }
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
            tray::setup_tray(app)?;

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
                        let ipc_router = ipc::build_ipc_router(app_handle.clone());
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
            commands::get_dashboard,
            commands::set_paused,
            commands::disconnect_mirror,
            commands::connect_mirror,
            commands::destroy_mirror_materialize,
            commands::destroy_mirror_delete,
            commands::upsert_membership,
            commands::remove_membership,
            commands::upsert_group,
            commands::remove_group,
            commands::save_settings,
            commands::share_folder,
            commands::create_repo_invite,
            commands::list_repo_invites,
            commands::revoke_repo_invite,
            commands::get_repo_availability,
            commands::get_repo_history,
            commands::restore_file_revision,
            commands::resolve_conflict,
            commands::run_chunk_gc,
            commands::join_repository,
            commands::list_live_members,
            commands::update_live_member,
            commands::discover_lan_peers,
            commands::pick_folder,
            commands::get_extension_health,
            commands::setup_macos_extensions,
            commands::open_extension_settings
        ])
        .run(tauri::generate_context!())
        .expect("error while running Magic Mirror desktop application");
}
