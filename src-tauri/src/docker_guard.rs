//! Garde-fou Docker Desktop.
//!
//! Avec Docker Desktop, Docker n'est disponible que si l'appli Windows tourne. Sans lui, un
//! runner accepterait des jobs et les ferait échouer. À chaque actualisation, si `docker info`
//! ne répond pas `FAILURES_BEFORE_PAUSE` fois de suite, on arrête les services des runners WSL
//! démarrés et libres, et on les note ; un runner occupé finit son job et sera arrêté au tour
//! suivant s'il est libre. Dès que Docker répond de nouveau, on redémarre exactement ceux-là.
//! Le job « Choix du runner » bascule sur GitHub entre-temps, puisque les runners sont hors ligne.

use crate::state::AppState;
use runnerdeck_core::inventory::{DockerMode, RunnerKind};
use runnerdeck_core::wsl::{self, ServiceAction};
use serde::Serialize;
use tauri::State;

#[derive(Debug, Default, Clone, Serialize)]
pub struct GuardState {
    /// Dernier résultat de `docker info` (None : pas encore vérifié ou garde-fou inactif).
    pub docker_ok: Option<bool>,
    /// Services arrêtés par le garde-fou, à redémarrer quand Docker revient.
    pub paused: Vec<String>,
    /// Échecs consécutifs de `docker info`.
    pub failures: u32,
}

/// Un `docker info` lent (machine chargée) ne suffit pas : il faut plusieurs échecs de suite.
pub const FAILURES_BEFORE_PAUSE: u32 = 3;

/// Un tour du garde-fou. `busy` : services des runners en train d'exécuter un job, à épargner.
pub async fn tick(state: &AppState, busy: &[String]) {
    let cfg = state.config();
    let services: Vec<String> = cfg
        .runners
        .iter()
        .filter(|r| r.kind == RunnerKind::Wsl)
        .map(|r| r.service.clone())
        .collect();
    let (DockerMode::Desktop, Some(distro), false) =
        (cfg.docker_mode, cfg.wsl_distro.clone(), services.is_empty())
    else {
        // Garde-fou inactif : on relance ce qu'il aurait laissé arrêté (changement de réglage).
        let paused = std::mem::take(&mut state.docker_guard.lock().unwrap().paused);
        if let Some(d) = &cfg.wsl_distro {
            let _ = wsl::services_ctl(&state.exec, d, &paused, ServiceAction::Start).await;
        }
        let mut g = state.docker_guard.lock().unwrap();
        g.docker_ok = None;
        g.failures = 0;
        return;
    };

    let ok = wsl::docker_usable(&state.exec, &distro).await;
    let failures = {
        let mut g = state.docker_guard.lock().unwrap();
        g.failures = if ok { 0 } else { g.failures + 1 };
        g.docker_ok = Some(ok || g.failures < FAILURES_BEFORE_PAUSE);
        g.failures
    };
    if !ok && failures < FAILURES_BEFORE_PAUSE {
        tracing::info!(
            failures,
            "docker info ne répond pas ; on attend la confirmation"
        );
        return;
    }

    if !ok {
        let active = wsl::services_active(&state.exec, &distro, &services)
            .await
            .unwrap_or_default();
        let to_stop: Vec<String> = services
            .iter()
            .zip(active)
            .filter(|(s, is_active)| *is_active && !busy.contains(s))
            .map(|(s, _)| s.clone())
            .collect();
        if to_stop.is_empty() {
            return;
        }
        match wsl::services_ctl(&state.exec, &distro, &to_stop, ServiceAction::Stop).await {
            Ok(()) => {
                tracing::warn!(
                    ?to_stop,
                    "Docker Desktop ne répond pas : runners mis en pause"
                );
                state.docker_guard.lock().unwrap().paused.extend(to_stop);
            }
            Err(e) => tracing::warn!("mise en pause impossible : {e}"),
        }
    } else {
        let paused = std::mem::take(&mut state.docker_guard.lock().unwrap().paused);
        if paused.is_empty() {
            return;
        }
        match wsl::services_ctl(&state.exec, &distro, &paused, ServiceAction::Start).await {
            Ok(()) => tracing::info!(?paused, "Docker Desktop répond : runners relancés"),
            Err(e) => tracing::warn!("relance impossible : {e}"),
        }
    }
}

#[tauri::command]
pub fn docker_guard_status(state: State<'_, AppState>) -> GuardState {
    state.docker_guard.lock().unwrap().clone()
}
