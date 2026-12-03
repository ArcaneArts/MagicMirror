use crate::{toggle_main_window, AppState};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, Manager};

pub fn setup_tray(app: &App) -> tauri::Result<()> {
    let show_item =
        MenuItem::with_id(app, "toggle", "Show / Hide Magic Mirror", true, None::<&str>)?;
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
    Ok(())
}
