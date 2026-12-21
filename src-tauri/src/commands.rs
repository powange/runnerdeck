//! Commandes Tauri appelées par l'interface. Aucune ne renvoie de secret.

use crate::state::AppState;
use runnerdeck_core::github::{GhRunner, Scope};
use runnerdeck_core::inventory::{Config, DockerMode, RunnerKind};
use runnerdeck_core::ops::{self, AddRequest, Ctx, Progress};
use runnerdeck_core::redact::redact;
use runnerdeck_core::secrets::GITHUB_TOKEN;
use runnerdeck_core::state::{merge, RunnerView};
use runnerdeck_core::wsl::{self, Prereqs, ServiceAction};
use runnerdeck_core::{github::GitHub, Error};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tauri::{AppHandle, Emitter, State};

/// Erreur renvoyée à l'interface : un message en français, toujours masqué.
#[derive(Debug, Serialize)]
pub struct UiError {
    message: String,
}

impl From<Error> for UiError {
    fn from(e: Error) -> Self {
        Self {
            message: redact(&e.to_string()),
        }
    }
}

type R<T> = Result<T, UiError>;

#[derive(Serialize)]
pub struct Account {
    login: String,
}

#[tauri::command]
pub async fn auth_save_token(state: State<'_, AppState>, token: String) -> R<Account> {
    let token = SecretString::from(token.trim().to_owned());
    let gh = GitHub::new(token.clone())?;
    let user = gh.user().await?;
    state.secrets.set(GITHUB_TOKEN, &token)?;
    tracing::info!(login = %user.login, "jeton GitHub enregistré");
    Ok(Account { login: user.login })
}

#[tauri::command]
pub async fn auth_status(state: State<'_, AppState>) -> R<Option<Account>> {
    match state.github() {
        Ok(gh) => Ok(Some(Account {
            login: gh.user().await?.login,
        })),
        Err(Error::NoToken) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[tauri::command]
pub fn auth_forget(state: State<'_, AppState>) -> R<()> {
    state.secrets.delete(GITHUB_TOKEN)?;
    Ok(())
}

#[derive(Serialize)]
pub struct RepoInfo {
    owner: String,
    name: String,
    full_name: String,
    private: bool,
}

#[tauri::command]
pub async fn repos_list(state: State<'_, AppState>) -> R<Vec<RepoInfo>> {
    let repos = state.github()?.admin_repos().await?;
    Ok(repos
        .into_iter()
        .map(|r| RepoInfo {
            owner: r.owner.login,
            name: r.name,
            full_name: r.full_name,
            private: r.private,
        })
        .collect())
}

/// Liste fusionnée : runners locaux (état du service + GitHub) et runners distants des mêmes cibles.
pub async fn collect_runners(state: &AppState) -> runnerdeck_core::Result<Vec<RunnerView>> {
    let cfg = state.config();
    let mut gh_lists: HashMap<Scope, Vec<GhRunner>> = HashMap::new();
    if let Ok(gh) = state.github() {
        for scope in cfg.scopes() {
            match gh.runners(&scope).await {
                Ok(list) => {
                    gh_lists.insert(scope, list);
                }
                Err(e) => {
                    tracing::warn!(scope = %scope.label(), "liste des runners indisponible : {}", redact(&e.to_string()))
                }
            }
        }
    }
    let wsl_services: Vec<String> = cfg
        .runners
        .iter()
        .filter(|r| r.kind == RunnerKind::Wsl)
        .map(|r| r.service.clone())
        .collect();
    let wsl_active = match &cfg.wsl_distro {
        Some(d) if !wsl_services.is_empty() => wsl::services_active(&state.exec, d, &wsl_services)
            .await
            .unwrap_or_else(|_| vec![false; wsl_services.len()]),
        _ => vec![false; wsl_services.len()],
    };
    let mut it = wsl_active.into_iter();
    let active: Vec<bool> = cfg
        .runners
        .iter()
        .map(|r| match r.kind {
            RunnerKind::Wsl => it.next().unwrap_or(false),
            RunnerKind::Windows => false, // v0.2
        })
        .collect();
    Ok(merge(&cfg.runners, &active, &gh_lists))
}

#[tauri::command]
pub async fn runners_list(state: State<'_, AppState>) -> R<Vec<RunnerView>> {
    Ok(collect_runners(&state).await?)
}

#[tauri::command]
pub async fn wsl_distros(state: State<'_, AppState>) -> R<Vec<String>> {
    Ok(wsl::distros(&state.exec).await?)
}

#[tauri::command]
pub async fn wsl_prereqs(state: State<'_, AppState>, distro: String) -> R<Prereqs> {
    Ok(wsl::prereqs(&state.exec, &distro).await?)
}

#[tauri::command]
pub async fn wsl_prepare(state: State<'_, AppState>, distro: String) -> R<Prereqs> {
    wsl::prepare(&state.exec, &distro).await?;
    Ok(wsl::prereqs(&state.exec, &distro).await?)
}

#[tauri::command]
pub async fn wsl_setup_docker(state: State<'_, AppState>, distro: String) -> R<Prereqs> {
    wsl::setup_docker(&state.exec, &distro).await?;
    Ok(wsl::prereqs(&state.exec, &distro).await?)
}

#[derive(Serialize, Deserialize)]
pub struct Settings {
    wsl_distro: Option<String>,
    docker_mode: DockerMode,
    refresh_seconds: u64,
    default_labels: Vec<String>,
    wsl_name_prefix: String,
    watched_scopes: Vec<Scope>,
}

impl From<&Config> for Settings {
    fn from(c: &Config) -> Self {
        Self {
            wsl_distro: c.wsl_distro.clone(),
            docker_mode: c.docker_mode,
            refresh_seconds: c.refresh_seconds,
            default_labels: c.default_labels.clone(),
            wsl_name_prefix: c.wsl_name_prefix.clone(),
            watched_scopes: c.watched_scopes.clone(),
        }
    }
}

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> Settings {
    Settings::from(&state.config())
}

#[tauri::command]
pub fn settings_set(app: AppHandle, state: State<'_, AppState>, settings: Settings) -> R<Settings> {
    wsl::validate_labels(&settings.default_labels)?;
    let cfg = state.update_config(|c| {
        c.wsl_distro = settings.wsl_distro.filter(|d| !d.trim().is_empty());
        c.docker_mode = settings.docker_mode;
        c.refresh_seconds = settings.refresh_seconds.clamp(5, 600);
        c.default_labels = settings.default_labels;
        c.wsl_name_prefix = settings.wsl_name_prefix;
        c.watched_scopes = settings.watched_scopes;
    })?;
    crate::keepalive::refresh(&app);
    Ok(Settings::from(&cfg))
}

#[tauri::command]
pub async fn suggest_names(
    state: State<'_, AppState>,
    scope: Scope,
    count: usize,
) -> R<Vec<String>> {
    let cfg = state.config();
    let mut taken: Vec<String> = cfg
        .runners
        .iter()
        .filter(|r| r.scope == scope)
        .map(|r| r.name.clone())
        .collect();
    if let Ok(list) = state.github()?.runners(&scope).await {
        taken.extend(list.into_iter().map(|r| r.name));
    }
    Ok(ops::suggest_names(
        &cfg.wsl_name_prefix,
        count.clamp(1, 16),
        &taken,
    ))
}

#[tauri::command]
pub async fn runner_add(
    app: AppHandle,
    state: State<'_, AppState>,
    request: AddRequest,
) -> R<Vec<String>> {
    let _guard = state.op_lock.lock().await;
    let gh = state.github()?;
    let ctx = Ctx {
        exec: &state.exec,
        github: &gh,
        cache_dir: state.cache_dir.clone(),
        distro: state.distro()?,
    };
    let emit = |p: Progress| {
        let _ = app.emit("operation:progress", p);
    };
    let (added, err) = ops::add_wsl_runners(&ctx, &request, &emit).await;
    let names: Vec<String> = added.iter().map(|r| r.name.clone()).collect();
    if !added.is_empty() {
        state.update_config(|c| {
            for r in added {
                c.remove(&r.scope, &r.name);
                c.runners.push(r);
            }
        })?;
        crate::keepalive::refresh(&app);
    }
    match err {
        Some(e) => Err(e.into()),
        None => Ok(names),
    }
}

#[tauri::command]
pub async fn runner_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: Scope,
    name: String,
) -> R<()> {
    let _guard = state.op_lock.lock().await;
    let runner = state
        .config()
        .find(&scope, &name)
        .cloned()
        .ok_or(Error::RunnerNotFound(name.clone()))?;
    let gh = state.github()?;
    let ctx = Ctx {
        exec: &state.exec,
        github: &gh,
        cache_dir: state.cache_dir.clone(),
        distro: state.distro()?,
    };
    let emit = |p: Progress| {
        let _ = app.emit("operation:progress", p);
    };
    ops::remove_wsl_runner(&ctx, &runner, &emit).await?;
    state.update_config(|c| c.remove(&scope, &name))?;
    crate::keepalive::refresh(&app);
    Ok(())
}

#[tauri::command]
pub async fn runner_service(
    state: State<'_, AppState>,
    scope: Scope,
    name: String,
    action: ServiceAction,
) -> R<()> {
    let runner = state
        .config()
        .find(&scope, &name)
        .cloned()
        .ok_or(Error::RunnerNotFound(name))?;
    wsl::service_ctl(&state.exec, &state.distro()?, &runner.service, action).await?;
    Ok(())
}

pub async fn service_all(state: &AppState, action: ServiceAction) -> runnerdeck_core::Result<()> {
    let cfg = state.config();
    let Some(distro) = cfg.wsl_distro.clone() else {
        return Ok(());
    };
    for r in cfg.runners.iter().filter(|r| r.kind == RunnerKind::Wsl) {
        wsl::service_ctl(&state.exec, &distro, &r.service, action).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn runners_service_all(state: State<'_, AppState>, action: ServiceAction) -> R<()> {
    Ok(service_all(&state, action).await?)
}

#[tauri::command]
pub async fn runner_logs(
    state: State<'_, AppState>,
    scope: Scope,
    name: String,
    lines: u32,
) -> R<String> {
    let runner = state
        .config()
        .find(&scope, &name)
        .cloned()
        .ok_or(Error::RunnerNotFound(name))?;
    Ok(wsl::service_logs(&state.exec, &state.distro()?, &runner.service, lines).await?)
}
