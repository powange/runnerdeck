//! Démarrage avec Windows : entrée « Exécuter » du registre de l'utilisateur (HKCU), sans UAC.
//! L'appli démarre alors fenêtre cachée : le garde-fou Docker et le maintien de WSL tournent
//! dès l'ouverture de session.

use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

/// Argument ajouté au lancement automatique : fenêtre cachée.
pub const HIDDEN_ARG: &str = "--minimized";

/// Aligne l'entrée du registre sur le réglage. Rien en mode développement, pour ne pas
/// inscrire l'exécutable de débogage.
pub fn sync(app: &AppHandle, enabled: bool) {
    if cfg!(debug_assertions) {
        return;
    }
    let launcher = app.autolaunch();
    if launcher.is_enabled().ok() == Some(enabled) {
        return;
    }
    let res = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    if let Err(e) = res {
        tracing::warn!("démarrage avec Windows : réglage non appliqué : {e}");
    }
}
