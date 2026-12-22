//! CPU et mémoire des runners, publiés à l'interface (événement `runners:usage`).
//!
//! Boucles séparées, pour qu'une source lente ne retarde pas les autres : WSL, Windows, et le serveur
//! qui rassemble les mesures des autres machines (une pour lire, une pour envoyer celles de ce PC).
//! Rien n'est mesuré quand la fenêtre est cachée ou réduite, sauf si une autre machine regarde les
//! chiffres de ce PC.

use crate::refresh::{learn_systems, RemoteSystems};
use crate::state::AppState;
use runnerdeck_core::inventory::{LocalRunner, RunnerKind};
use runnerdeck_core::redact::redact;
use runnerdeck_core::relay::{AgentReport, MachineSystem, ServerState, MAX_AGE_SECS};
use runnerdeck_core::state::{RunnerView, Status, System};
use runnerdeck_core::usage::{processes, service_pids, Host, RunnerUsage, WinSampler, WslSampler};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const EVENT: &str = "runners:usage";
/// Délai entre deux publications.
const EVERY: Duration = Duration::from_secs(5);
/// Relevé des processus Windows, et réaction à l'ouverture de la fenêtre.
const TICK: Duration = Duration::from_secs(1);
/// Après un échec, on laisse WSL tranquille un moment.
const RETRY: Duration = Duration::from_secs(30);

fn window_shown(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
}

/// Par type de runner : date et chiffres de la dernière mesure.
pub type LocalUsage = HashMap<RunnerKind, (Instant, Vec<RunnerUsage>)>;

fn wanted(app: &AppHandle, state: &AppState) -> bool {
    window_shown(app) || state.watched.load(Ordering::Relaxed)
}

fn publish_local(app: &AppHandle, kind: RunnerKind, usage: Vec<RunnerUsage>) {
    app.state::<AppState>()
        .local_usage
        .lock()
        .unwrap()
        .insert(kind, (Instant::now(), usage.clone()));
    publish(app, usage);
}

/// Runners locaux de ce type dont le service tournait à la dernière actualisation.
fn started(state: &AppState, kind: RunnerKind) -> Vec<LocalRunner> {
    let stopped: Vec<(String, String)> = match &*state.last_update.lock().unwrap() {
        Some(u) => u
            .runners
            .iter()
            .filter(|v| v.local && v.status == Status::Stopped)
            .map(|v| (v.scope_label.clone(), v.name.clone()))
            .collect(),
        None => return vec![],
    };
    state
        .config()
        .runners
        .into_iter()
        .filter(|r| r.kind == kind && !stopped.contains(&(r.scope.label(), r.name.clone())))
        .collect()
}

fn publish(app: &AppHandle, usage: Vec<RunnerUsage>) {
    if !usage.is_empty() {
        let _ = app.emit(EVENT, usage);
    }
}

async fn wsl_loop(app: AppHandle, host: Host) {
    let mut sampler = WslSampler::default();
    loop {
        let state = app.state::<AppState>();
        // Pendant un ajout, une suppression ou un nettoyage, on laisse WSL à l'opération.
        let free = state.op_lock.try_lock().is_ok();
        let runners = started(&state, RunnerKind::Wsl);
        let (true, true, false, Some(distro)) = (
            wanted(&app, &state),
            free,
            runners.is_empty(),
            state.config().wsl_distro,
        ) else {
            sampler.reset();
            tokio::time::sleep(TICK).await;
            continue;
        };
        let wait = match sampler.sample(&state.exec, &distro, &runners, &host).await {
            Ok(usage) => {
                // Première mesure : la suivante, qui donne le CPU, vient sans attendre.
                let first = usage.iter().any(|u| u.cpu.is_none());
                publish_local(&app, RunnerKind::Wsl, usage);
                if first {
                    TICK
                } else {
                    EVERY
                }
            }
            Err(e) => {
                tracing::warn!("consommation des runners WSL : {}", redact(&e.to_string()));
                sampler.reset();
                RETRY
            }
        };
        tokio::time::sleep(wait).await;
    }
}

async fn windows_loop(app: AppHandle, host: Host) {
    let mut sampler = WinSampler::default();
    let mut published: Option<Instant> = None;
    loop {
        let state = app.state::<AppState>();
        let runners = started(&state, RunnerKind::Windows);
        if !wanted(&app, &state) || runners.is_empty() {
            sampler.reset();
            published = None;
            tokio::time::sleep(TICK).await;
            continue;
        }
        let services: Vec<String> = runners.iter().map(|r| r.service.clone()).collect();
        match processes() {
            Ok(list) => {
                sampler.tick(&service_pids(&services), &list);
                if published.map_or(true, |t| t.elapsed() >= EVERY) {
                    let usage = sampler.report(&runners, &host, Instant::now());
                    let first = usage.iter().any(|u| u.cpu.is_none());
                    publish_local(&app, RunnerKind::Windows, usage);
                    published = (!first).then(Instant::now);
                }
                tokio::time::sleep(TICK).await;
            }
            Err(e) => {
                tracing::warn!("consommation des runners Windows : {e}");
                sampler.reset();
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

/// Chiffres et système des runners distants affichés. L'adresse GitHub donnée à `config.sh` a pu être
/// tapée avec une autre casse : on reprend le nom et la cible de la liste GitHub.
fn remote_usage(server: ServerState, views: &[RunnerView]) -> (Vec<RunnerUsage>, RemoteSystems) {
    let mut usage = Vec::new();
    let mut systems = RemoteSystems::new();
    for m in server.machines {
        if m.age_secs > MAX_AGE_SECS {
            continue;
        }
        let system = match m.report.system {
            MachineSystem::Linux => System::Linux,
            MachineSystem::Wsl => System::Wsl,
        };
        for u in m.report.runners {
            let Some(view) = views.iter().find(|v| {
                !v.local
                    && v.name.eq_ignore_ascii_case(&u.name)
                    && v.scope_label.eq_ignore_ascii_case(&u.scope_label)
            }) else {
                continue;
            };
            systems.insert((view.scope_label.clone(), view.name.clone()), system);
            usage.push(RunnerUsage {
                scope_label: view.scope_label.clone(),
                name: view.name.clone(),
                ..u
            });
        }
    }
    (usage, systems)
}

async fn remote_loop(app: AppHandle) {
    let mut failing = false;
    loop {
        let state = app.state::<AppState>();
        let views = state
            .last_update
            .lock()
            .unwrap()
            .as_ref()
            .map(|u| u.runners.clone());
        let (true, Some(views), Ok(Some(client))) = (window_shown(&app), views, state.relay())
        else {
            tokio::time::sleep(TICK).await;
            continue;
        };
        match client.fetch().await {
            Ok(server) => {
                failing = false;
                let (usage, systems) = remote_usage(server, &views);
                publish(&app, usage);
                learn_systems(&app, systems);
            }
            Err(e) => {
                // Un seul message par panne : le serveur peut rester éteint longtemps.
                if !failing {
                    tracing::warn!("mesures des autres machines : {}", redact(&e.to_string()));
                }
                failing = true;
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// Envoie au serveur les chiffres des runners de ce PC, pour les RunnerDeck des autres machines.
/// Sans personne pour les regarder, l'envoi continue, vide : sa réponse dit quand mesurer.
async fn share_loop(app: AppHandle) {
    // Un agent peut tourner dans WSL, dont le nom est aussi celui du PC : on distingue les deux.
    let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
    let machine = format!("{pc} (RunnerDeck)");
    let mut failing = false;
    loop {
        tokio::time::sleep(EVERY).await;
        let state = app.state::<AppState>();
        let client = match state.relay() {
            Ok(Some(client)) if !state.config().runners.is_empty() => client,
            _ => {
                state.watched.store(false, Ordering::Relaxed);
                continue;
            }
        };
        let runners = state
            .local_usage
            .lock()
            .unwrap()
            .values()
            .filter(|(at, _)| at.elapsed().as_secs() <= MAX_AGE_SECS)
            .flat_map(|(_, usage)| usage.clone())
            .collect();
        let report = AgentReport {
            machine: machine.clone(),
            // Ne sert que pour les runners Linux ; GitHub reconnaît lui-même ceux de Windows.
            system: MachineSystem::Wsl,
            version: env!("CARGO_PKG_VERSION").into(),
            paused: !wanted(&app, &state),
            runners,
        };
        let watched = match client.push(&report).await {
            Ok(watched) => {
                failing = false;
                watched
            }
            Err(e) => {
                if !failing {
                    tracing::warn!("envoi des mesures de ce PC : {}", redact(&e.to_string()));
                }
                failing = true;
                false
            }
        };
        state.watched.store(watched, Ordering::Relaxed);
    }
}

pub fn spawn_loops(app: AppHandle) {
    let host = Host::current();
    tauri::async_runtime::spawn(wsl_loop(app.clone(), host));
    tauri::async_runtime::spawn(windows_loop(app.clone(), host));
    tauri::async_runtime::spawn(remote_loop(app.clone()));
    tauri::async_runtime::spawn(share_loop(app));
}
