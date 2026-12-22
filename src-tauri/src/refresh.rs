//! Actualisation unique : la boucle de fond interroge WSL et GitHub, puis publie le résultat à
//! l'interface (événement `runners:updated`). La page n'interroge plus rien elle-même : elle lit
//! le dernier état connu, ou demande une actualisation immédiate (bouton, après une action).

use crate::commands::collect_runners;
use crate::docker_guard::GuardState;
use crate::state::AppState;
use runnerdeck_core::github::{days_until, GitHub};
use runnerdeck_core::inventory::RunnerKind;
use runnerdeck_core::state::{summary, RunnerView, Status, System};
use runnerdeck_core::{redact::redact, wsl};
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

pub const EVENT: &str = "runners:updated";
/// Délai entre deux lectures de l'expiration du jeton.
const TOKEN_CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Prévenir à partir de ce nombre de jours avant l'expiration du jeton.
pub const TOKEN_WARN_DAYS: i64 = 7;
const WEEK: u64 = 7 * 24 * 3600;

/// Ce que l'interface affiche : runners, garde-fou Docker et état du jeton.
#[derive(Debug, Clone, Serialize)]
pub struct RunnersUpdate {
    pub runners: Vec<RunnerView>,
    pub guard: GuardState,
    /// Heure de l'actualisation (millisecondes depuis 1970).
    pub updated_at: u64,
    /// Date d'expiration du jeton (AAAA-MM-JJ), si GitHub la donne.
    pub token_expires: Option<String>,
    /// Jours restants avant l'expiration du jeton (négatif : expiré).
    pub token_days_left: Option<i64>,
}

#[derive(Default)]
pub struct TokenInfo {
    pub expires: Option<String>,
    pub checked: Option<Instant>,
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn token_view(state: &AppState) -> (Option<String>, Option<i64>) {
    let expires = state.token.lock().unwrap().expires.clone();
    let days = expires.as_deref().and_then(|d| days_until(d, now_unix()));
    (expires, days)
}

/// Relit l'expiration du jeton si la dernière lecture date de plus de six heures.
async fn check_token(state: &AppState, gh: &GitHub) {
    let due = state
        .token
        .lock()
        .unwrap()
        .checked
        .map_or(true, |t| t.elapsed() >= TOKEN_CHECK_EVERY);
    if !due {
        return;
    }
    match gh.user_with_expiration().await {
        Ok((_, expires)) => {
            let mut t = state.token.lock().unwrap();
            t.expires = expires;
            t.checked = Some(Instant::now());
        }
        Err(e) => tracing::warn!("expiration du jeton illisible : {}", redact(&e.to_string())),
    }
}

/// Mémorise l'expiration lue ailleurs (enregistrement du jeton, page des réglages).
pub fn set_token_expiration(state: &AppState, expires: Option<String>) {
    let mut t = state.token.lock().unwrap();
    t.expires = expires;
    t.checked = Some(Instant::now());
}

/// (cible, nom) → système.
pub type RemoteSystems = HashMap<(String, String), System>;

/// GitHub dit « Linux » même sous WSL : la machine, elle, fait la différence. Pour le reste
/// (Windows, macOS), GitHub fait foi.
fn apply_systems(runners: &mut [RunnerView], systems: &RemoteSystems) {
    for v in runners
        .iter_mut()
        .filter(|v| !v.local && v.system == Some(System::Linux))
    {
        if let Some(s) = systems.get(&(v.scope_label.clone(), v.name.clone())) {
            v.system = Some(*s);
        }
    }
}

/// Mémorise les systèmes donnés par les agents ; s'il y a du nouveau, l'interface suit aussitôt.
pub fn learn_systems(app: &AppHandle, systems: RemoteSystems) {
    let state = app.state::<AppState>();
    {
        let mut known = state.remote_systems.lock().unwrap();
        if systems.iter().all(|(k, s)| known.get(k) == Some(s)) {
            return;
        }
        known.extend(systems.clone());
    }
    let update = state.last_update.lock().unwrap().clone();
    if let Some(mut update) = update {
        apply_systems(&mut update.runners, &systems);
        publish(app, &update);
    }
}

fn build(state: &AppState, mut runners: Vec<RunnerView>) -> RunnersUpdate {
    apply_systems(&mut runners, &state.remote_systems.lock().unwrap());
    let (token_expires, token_days_left) = token_view(state);
    RunnersUpdate {
        runners,
        guard: state.docker_guard.lock().unwrap().clone(),
        updated_at: now_unix() * 1000,
        token_expires,
        token_days_left,
    }
}

fn publish(app: &AppHandle, update: &RunnersUpdate) {
    let state = app.state::<AppState>();
    *state.last_update.lock().unwrap() = Some(update.clone());
    let _ = app.emit(EVENT, update);
    let Some(tray) = app.tray_by_id(crate::tray::TRAY_ID) else {
        return;
    };
    // `summary` ne compte que les runners de ce PC, pas ceux des autres machines.
    let (busy, idle) = summary(&update.runners);
    crate::tray::set_busy(&tray, busy > 0);
    let mut text = if !update.guard.paused.is_empty() {
        "RunnerDeck : en pause, Docker Desktop ne répond pas".to_owned()
    } else {
        format!("RunnerDeck : {busy} occupés / {idle} libres")
    };
    match update.token_days_left {
        Some(d) if d < 0 => text.push_str("\nJeton GitHub expiré"),
        Some(d) if d <= TOKEN_WARN_DAYS => {
            text.push_str(&format!("\nJeton GitHub : expire dans {d} j"))
        }
        _ => {}
    }
    let _ = tray.set_tooltip(Some(text));
}

/// Actualisation immédiate demandée par l'interface (sans passer par le garde-fou Docker).
pub async fn refresh_now(app: &AppHandle) -> runnerdeck_core::Result<RunnersUpdate> {
    let state = app.state::<AppState>();
    let runners = collect_runners(&state).await?;
    let update = build(&state, runners);
    publish(app, &update);
    Ok(update)
}

/// Un tour de la boucle de fond : runners, garde-fou Docker (qui épargne les runners occupés),
/// jeton, puis publication.
/// Un runner local occupé dont le job n'a pas encore été trouvé.
fn job_pending(runners: &[RunnerView]) -> bool {
    runners
        .iter()
        .any(|v| v.local && v.status == Status::Busy && v.job.is_none())
}

/// Renvoie vrai si un runner local est occupé sans job connu : la boucle repasse alors plus tôt.
async fn tick(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    if let Ok(gh) = state.github() {
        check_token(&state, &gh).await;
    }
    let runners = match collect_runners(&state).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("actualisation impossible : {}", redact(&e.to_string()));
            return false;
        }
    };
    let cfg = state.config();
    let busy_services: Vec<String> = runners
        .iter()
        .filter(|v| v.local && v.status == Status::Busy)
        .filter_map(|v| cfg.find(&v.scope, &v.name))
        .map(|r| r.service.clone())
        .collect();
    let paused_before = state.docker_guard.lock().unwrap().paused.len();
    crate::docker_guard::tick(&state, &busy_services).await;
    let paused_after = state.docker_guard.lock().unwrap().paused.len();
    // Si le garde-fou vient d'arrêter ou de relancer des runners, on relit leur état.
    let runners = if paused_before != paused_after {
        collect_runners(&state).await.unwrap_or(runners)
    } else {
        runners
    };
    let pending = job_pending(&runners);
    publish(app, &build(&state, runners));
    pending
}

/// Nettoyage hebdomadaire (Docker et anciens journaux), sans arrêter les runners.
async fn weekly_cleanup(app: &AppHandle) {
    let state = app.state::<AppState>();
    let cfg = state.config();
    let has_wsl = cfg.runners.iter().any(|r| r.kind == RunnerKind::Wsl);
    let due = cfg
        .last_cleanup
        .map_or(true, |t| now_unix().saturating_sub(t) >= WEEK);
    let (true, true, true, Some(distro)) = (cfg.weekly_cleanup, has_wsl, due, cfg.wsl_distro)
    else {
        return;
    };
    let Ok(_guard) = state.op_lock.try_lock() else {
        return;
    };
    match wsl::cleanup(&state.exec, &distro).await {
        Ok(report) => tracing::info!("nettoyage hebdomadaire :\n{report}"),
        Err(e) => tracing::warn!("nettoyage hebdomadaire en échec : {e}"),
    }
    let _ = state.update_config(|c| c.last_cleanup = Some(now_unix()));
}

/// Boucle de fond, à l'intervalle des réglages.
/// Intervalle court quand un job vient de démarrer et que GitHub ne l'a pas encore listé.
const QUICK_SECS: u64 = 5;
/// Nombre maximal de tours rapprochés de suite, pour ne pas épuiser le quota de l'API.
const QUICK_MAX: u32 = 6;

pub fn spawn_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut quick = 0u32;
        loop {
            let state = app.state::<AppState>();
            let mut secs = state.config().refresh_seconds.max(5);
            // Pendant un ajout, une suppression ou un nettoyage, on laisse WSL à l'opération.
            let free = state.op_lock.try_lock().is_ok();
            if free {
                let pending = tick(&app).await;
                crate::keepalive::refresh(&app);
                weekly_cleanup(&app).await;
                quick = if pending { quick + 1 } else { 0 };
                if pending && quick <= QUICK_MAX {
                    secs = secs.min(QUICK_SECS);
                }
            }
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
    });
}
