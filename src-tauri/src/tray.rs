//! Icône de la barre des tâches : infobulle « N occupés / M libres » et menu rapide.

use crate::commands::{collect_runners, service_all};
use crate::state::AppState;
use runnerdeck_core::state::summary;
use runnerdeck_core::wsl::ServiceAction;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

pub const TRAY_ID: &str = "main";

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

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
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
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Boucle de fond : met à jour l'infobulle à l'intervalle des réglages.
pub fn spawn_refresh_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            let state = app.state::<AppState>();
            let secs = state.config().refresh_seconds.max(5);
            // Pendant un ajout ou une suppression, on laisse WSL à l'opération en cours.
            if state.op_lock.try_lock().is_err() {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                continue;
            }
            crate::docker_guard::tick(&state).await;
            if let Ok(views) = collect_runners(&state).await {
                let (busy, idle) = summary(&views);
                let paused = !state.docker_guard.lock().unwrap().paused.is_empty();
                let text = if paused {
                    "RunnerDeck : en pause, Docker Desktop ne répond pas".to_owned()
                } else {
                    format!("RunnerDeck : {busy} occupés / {idle} libres")
                };
                if let Some(tray) = app.tray_by_id(TRAY_ID) {
                    let _ = tray.set_tooltip(Some(text));
                }
            }
            crate::keepalive::refresh(&app);
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
        }
    });
}
