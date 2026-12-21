//! Garde-fou Docker Desktop.
//!
//! Avec Docker Desktop, Docker n'est disponible que si l'appli Windows tourne. Sans lui, un
//! runner accepterait des jobs et les ferait échouer. À chaque actualisation, si `docker info`
//! ne répond pas, on arrête les services des runners WSL démarrés et on les note ; dès que Docker
//! répond de nouveau, on redémarre exactement ceux-là. Le job « Choix du runner » bascule sur
//! GitHub entre-temps, puisque les runners sont hors ligne.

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
}

pub async fn tick(state: &AppState) {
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
            for s in paused {
                let _ = wsl::service_ctl(&state.exec, d, &s, ServiceAction::Start).await;
            }
        }
        state.docker_guard.lock().unwrap().docker_ok = None;
        return;
    };

    let ok = wsl::docker_usable(&state.exec, &distro).await;
    state.docker_guard.lock().unwrap().docker_ok = Some(ok);

    if !ok {
        let active = wsl::services_active(&state.exec, &distro, &services)
            .await
            .unwrap_or_default();
        for (service, is_active) in services.iter().zip(active) {
            if is_active
                && wsl::service_ctl(&state.exec, &distro, service, ServiceAction::Stop)
                    .await
                    .is_ok()
            {
                tracing::warn!(%service, "Docker Desktop ne répond pas : runner mis en pause");
                state
                    .docker_guard
                    .lock()
                    .unwrap()
                    .paused
                    .push(service.clone());
            }
        }
    } else {
        let paused = std::mem::take(&mut state.docker_guard.lock().unwrap().paused);
        for service in paused {
            match wsl::service_ctl(&state.exec, &distro, &service, ServiceAction::Start).await {
                Ok(()) => tracing::info!(%service, "Docker Desktop répond : runner relancé"),
                Err(e) => tracing::warn!(%service, "relance impossible : {e}"),
            }
        }
    }
}

#[tauri::command]
pub fn docker_guard_status(state: State<'_, AppState>) -> GuardState {
    state.docker_guard.lock().unwrap().clone()
}
