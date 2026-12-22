//! Icône de la barre des tâches : pastille orange pendant un job sur ce PC, infobulle
//! « N occupés / M libres » et menu rapide.

use crate::commands::service_all;
use crate::state::AppState;
use runnerdeck_core::wsl::ServiceAction;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

pub const TRAY_ID: &str = "main";

const ICON_IDLE: Image<'static> = tauri::include_image!("icons/32x32.png");
/// La même, avec une pastille orange en haut à droite.
const ICON_BUSY: Image<'static> = tauri::include_image!("icons/tray-busy.png");

/// Icône affichée en ce moment : on ne la redessine que si l'état change.
static BUSY_SHOWN: AtomicBool = AtomicBool::new(false);

/// Affiche ou retire la pastille « job en cours ».
pub fn set_busy(tray: &TrayIcon, busy: bool) {
    if BUSY_SHOWN.swap(busy, Ordering::Relaxed) == busy {
        return;
    }
    let icon = if busy { ICON_BUSY } else { ICON_IDLE };
    if let Err(e) = tray.set_icon(Some(icon)) {
        // On réessaiera à la prochaine actualisation.
        BUSY_SHOWN.store(!busy, Ordering::Relaxed);
        tracing::warn!("icône de la barre des tâches non changée : {e}");
    }
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Ouvrir RunnerDeck", true, None::<&str>)?;
    let start = MenuItem::with_id(app, "start_all", "Tout démarrer", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop_all", "Tout arrêter", true, None::<&str>)?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        "Quitter (les runners continuent)",
        true,
        None::<&str>,
    )?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &sep1, &start, &stop, &sep2, &quit])?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(ICON_IDLE)
        .tooltip("RunnerDeck")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "start_all" | "stop_all" => {
                let action = if event.id.as_ref() == "start_all" {
                    ServiceAction::Start
                } else {
                    ServiceAction::Stop
                };
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let state = app.state::<AppState>();
                    if let Err(e) = service_all(&state, action).await {
                        tracing::warn!("action groupée en échec : {e}");
                    }
                    let _ = crate::refresh::refresh_now(&app).await;
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // Clic gauche : fenêtre principale (l'aperçu flottant arrive en v0.3).
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
