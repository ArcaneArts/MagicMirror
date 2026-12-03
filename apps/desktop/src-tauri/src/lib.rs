pub mod state;

use state::{
    fetch_live_status, AppSettings, DashboardSnapshot, DesktopState, Membership, StateStore,
    SyncGroup,
};
use std::sync::Mutex;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};

struct AppState(Mutex<StateStore>);

fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

#[tauri::command]
async fn get_dashboard(store: State<'_, AppState>) -> Result<DashboardSnapshot, String> {
    let state = store.0.lock().map_err(|e| e.to_string())?.state();
    let live = fetch_live_status(&state.settings).await;
    Ok(DashboardSnapshot { state, live })
}

#[tauri::command]
fn set_paused(store: State<'_, AppState>, paused: bool) -> Result<DesktopState, String> {
    store
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .set_paused(paused)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn upsert_membership(
    store: State<'_, AppState>,
    member: Membership,
) -> Result<DesktopState, String> {
    store
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .upsert_membership(member)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_membership(store: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
    store
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .remove_membership(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn upsert_group(store: State<'_, AppState>, group: SyncGroup) -> Result<DesktopState, String> {
    store
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .upsert_group(group)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_group(store: State<'_, AppState>, id: String) -> Result<DesktopState, String> {
    store
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .remove_group(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_settings(
    store: State<'_, AppState>,
    settings: AppSettings,
) -> Result<DashboardSnapshot, String> {
    let state = store
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .save_settings(settings)
        .map_err(|e| e.to_string())?;
    let live = fetch_live_status(&state.settings).await;
    Ok(DashboardSnapshot { state, live })
}

pub fn run() {
    tracing_subscriber::fmt().with_target(false).init();
    let store = StateStore::open(StateStore::default_path()).expect("open desktop state");

    tauri::Builder::default()
        .manage(AppState(Mutex::new(store)))
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "toggle", "Show / Hide Magic Mirror", true, None::<&str>)?;
            let pause_item = MenuItem::with_id(app, "pause", "Toggle Pause Sync", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit Magic Mirror", true, None::<&str>)?;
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
                            if let Ok(mut guard) = state.0.lock() {
                                let next = !guard.state().paused;
                                let _ = guard.set_paused(next);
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

            // Respect start_minimized_to_tray preference without stealing focus.
            if let Some(state) = app.try_state::<AppState>() {
                if let Ok(guard) = state.0.lock() {
                    if guard.state().settings.start_minimized_to_tray {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.hide();
                        }
                    }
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
            upsert_membership,
            remove_membership,
            upsert_group,
            remove_group,
            save_settings
        ])
        .run(tauri::generate_context!())
        .expect("error while running Magic Mirror desktop application");
}
