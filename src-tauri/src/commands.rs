//! Commandes Tauri appelées par l'interface. Aucune ne renvoie de secret.

use crate::refresh::RunnersUpdate;
use crate::state::AppState;
use runnerdeck_core::github::{days_until, Job};
use runnerdeck_core::github::{GhRunner, Scope};
use runnerdeck_core::inventory::{Config, DockerMode, RunnerKind};
use runnerdeck_core::ops::{self, AddRequest, Ctx, Progress, WinCtx};
use runnerdeck_core::redact::redact;
use runnerdeck_core::relay::{normalize_url, RelayClient, ServerState};
use runnerdeck_core::secrets::{GITHUB_TOKEN, SERVER_KEY};
use runnerdeck_core::state::{attach_jobs, merge, RunnerView, Status};
use runnerdeck_core::winrunner::{self, HelperOp, HelperRequest};
use runnerdeck_core::wintools::{self, Tool, ToolsStatus};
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
    /// Date d'expiration du jeton (AAAA-MM-JJ), si GitHub la donne.
    expires: Option<String>,
    /// Jours restants avant l'expiration (négatif : expiré).
    days_left: Option<i64>,
}

fn account(state: &AppState, login: String, expires: Option<String>) -> Account {
    crate::refresh::set_token_expiration(state, expires.clone());
    let days_left = expires
        .as_deref()
        .and_then(|d| days_until(d, crate::refresh::now_unix()));
    Account {
        login,
        expires,
        days_left,
    }
}

#[tauri::command]
pub async fn auth_save_token(state: State<'_, AppState>, token: String) -> R<Account> {
    let token = SecretString::from(token.trim().to_owned());
    let gh = GitHub::new(token.clone())?;
    let (user, expires) = gh.user_with_expiration().await?;
    state.secrets.set(GITHUB_TOKEN, &token)?;
    tracing::info!(login = %user.login, ?expires, "jeton GitHub enregistré");
    Ok(account(&state, user.login, expires))
}

#[tauri::command]
pub async fn auth_status(state: State<'_, AppState>) -> R<Option<Account>> {
    match state.github() {
        Ok(gh) => {
            let (user, expires) = gh.user_with_expiration().await?;
            Ok(Some(account(&state, user.login, expires)))
        }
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
    let win_services: Vec<String> = cfg
        .runners
        .iter()
        .filter(|r| r.kind == RunnerKind::Windows)
        .map(|r| r.service.clone())
        .collect();
    let win_active = if win_services.is_empty() {
        vec![]
    } else {
        tokio::task::spawn_blocking(move || winrunner::services_running(&win_services))
            .await
            .unwrap_or_default()
    };
    let mut it = wsl_active.into_iter();
    let mut wit = win_active.into_iter();
    let active: Vec<bool> = cfg
        .runners
        .iter()
        .map(|r| match r.kind {
            RunnerKind::Wsl => it.next().unwrap_or(false),
            RunnerKind::Windows => wit.next().unwrap_or(false),
        })
        .collect();
    let mut views = merge(&cfg.runners, &active, &gh_lists);
    if let Ok(gh) = state.github() {
        let jobs = running_jobs(state, &gh, &views).await;
        attach_jobs(&mut views, &jobs);
    }
    Ok(views)
}

/// Durée de vie du cache des dépôts d'une organisation.
const ORG_REPOS_TTL: std::time::Duration = std::time::Duration::from_secs(600);
/// Dépôts d'une organisation examinés au plus pour trouver les jobs de ses runners.
const ORG_REPOS_MAX: u32 = 15;

/// Jobs en cours, seulement pour les cibles qui ont au moins un runner occupé. Pour une
/// organisation, on parcourt ses dépôts les plus récemment poussés jusqu'à avoir trouvé le job
/// de chaque runner occupé.
async fn running_jobs(
    state: &AppState,
    gh: &GitHub,
    views: &[RunnerView],
) -> HashMap<Scope, Vec<Job>> {
    let mut out: HashMap<Scope, Vec<Job>> = HashMap::new();
    let mut busy: HashMap<Scope, Vec<&str>> = HashMap::new();
    for v in views.iter().filter(|v| v.status == Status::Busy) {
        busy.entry(v.scope.clone()).or_default().push(&v.name);
    }
    for (scope, names) in busy {
        let repos: Vec<(String, String)> = match &scope {
            Scope::Repo { owner, repo } => vec![(owner.clone(), repo.clone())],
            Scope::Org { org } => org_repos(state, gh, org)
                .await
                .into_iter()
                .map(|r| (org.clone(), r))
                .collect(),
        };
        let mut found: Vec<Job> = Vec::new();
        for (owner, repo) in repos {
            match gh.running_jobs(&owner, &repo).await {
                Ok(jobs) => found.extend(jobs),
                Err(e) => {
                    tracing::warn!(%owner, %repo, "jobs en cours illisibles : {}", redact(&e.to_string()));
                }
            }
            let all_found = names
                .iter()
                .all(|n| found.iter().any(|j| j.runner_name.as_deref() == Some(*n)));
            if all_found {
                break;
            }
        }
        out.insert(scope, found);
    }
    out
}

async fn org_repos(state: &AppState, gh: &GitHub, org: &str) -> Vec<String> {
    if let Some((at, list)) = state.org_repos.lock().unwrap().get(org) {
        if at.elapsed() < ORG_REPOS_TTL {
            return list.clone();
        }
    }
    match gh.org_repos_recent(org, ORG_REPOS_MAX).await {
        Ok(repos) => {
            let names: Vec<String> = repos.into_iter().map(|r| r.name).collect();
            state
                .org_repos
                .lock()
                .unwrap()
                .insert(org.to_owned(), (std::time::Instant::now(), names.clone()));
            names
        }
        Err(e) => {
            tracing::debug!(%org, "dépôts de l'organisation illisibles : {}", redact(&e.to_string()));
            vec![]
        }
    }
}

/// Dernier état connu (sans rien interroger), ou actualisation immédiate si `force` ou s'il
/// n'y en a pas encore.
#[tauri::command]
pub async fn runners_list(
    app: AppHandle,
    state: State<'_, AppState>,
    force: Option<bool>,
) -> R<RunnersUpdate> {
    if !force.unwrap_or(false) {
        if let Some(u) = state.last_update.lock().unwrap().clone() {
            return Ok(u);
        }
    }
    Ok(crate::refresh::refresh_now(&app).await?)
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
    win_name_prefix: String,
    win_default_labels: Vec<String>,
    watched_scopes: Vec<Scope>,
    #[serde(default = "yes")]
    start_with_windows: bool,
    #[serde(default)]
    weekly_cleanup: bool,
    /// Lecture seule : date du dernier nettoyage (secondes depuis 1970).
    #[serde(default)]
    last_cleanup: Option<u64>,
}

fn yes() -> bool {
    true
}

impl From<&Config> for Settings {
    fn from(c: &Config) -> Self {
        Self {
            wsl_distro: c.wsl_distro.clone(),
            docker_mode: c.docker_mode,
            refresh_seconds: c.refresh_seconds,
            default_labels: c.default_labels.clone(),
            wsl_name_prefix: c.wsl_name_prefix.clone(),
            win_name_prefix: c.win_name_prefix.clone(),
            win_default_labels: c.win_default_labels.clone(),
            watched_scopes: c.watched_scopes.clone(),
            start_with_windows: c.start_with_windows,
            weekly_cleanup: c.weekly_cleanup,
            last_cleanup: c.last_cleanup,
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
    wsl::validate_labels(&settings.win_default_labels)?;
    let cfg = state.update_config(|c| {
        c.wsl_distro = settings.wsl_distro.filter(|d| !d.trim().is_empty());
        c.docker_mode = settings.docker_mode;
        c.refresh_seconds = settings.refresh_seconds.clamp(5, 600);
        c.default_labels = settings.default_labels;
        c.wsl_name_prefix = settings.wsl_name_prefix;
        c.win_name_prefix = settings.win_name_prefix;
        c.win_default_labels = settings.win_default_labels;
        c.watched_scopes = settings.watched_scopes;
        c.start_with_windows = settings.start_with_windows;
        c.weekly_cleanup = settings.weekly_cleanup;
    })?;
    crate::autostart::sync(&app, cfg.start_with_windows);
    crate::keepalive::refresh(&app);
    Ok(Settings::from(&cfg))
}

/// Serveur de mesures des autres machines. La clé n'est jamais renvoyée à l'interface.
#[derive(Serialize)]
pub struct ServerSettings {
    url: String,
    has_key: bool,
}

#[tauri::command]
pub fn server_get(state: State<'_, AppState>) -> R<ServerSettings> {
    Ok(ServerSettings {
        url: state.config().server_url.unwrap_or_default(),
        has_key: state.secrets.get(SERVER_KEY)?.is_some(),
    })
}

/// Interroge le serveur avec les valeurs saisies ; clé vide : celle déjà enregistrée.
#[tauri::command]
pub async fn server_test(state: State<'_, AppState>, url: String, key: String) -> R<ServerState> {
    let key = match key.trim() {
        "" => state
            .secrets
            .get(SERVER_KEY)?
            .ok_or_else(|| Error::Invalid("saisis la clé d'accès du serveur".into()))?,
        k => SecretString::from(k.to_owned()),
    };
    Ok(RelayClient::new(&url, key)?.fetch().await?)
}

/// Enregistre l'adresse et, si elle est saisie, la clé.
#[tauri::command]
pub fn server_save(state: State<'_, AppState>, url: String, key: String) -> R<ServerSettings> {
    let url = normalize_url(&url)?;
    let key = key.trim();
    if !key.is_empty() {
        state
            .secrets
            .set(SERVER_KEY, &SecretString::from(key.to_owned()))?;
    } else if state.secrets.get(SERVER_KEY)?.is_none() {
        return Err(Error::Invalid("saisis la clé d'accès du serveur".into()).into());
    }
    state.update_config(|c| c.server_url = Some(url))?;
    server_get(state)
}

#[tauri::command]
pub fn server_forget(state: State<'_, AppState>) -> R<()> {
    state.secrets.delete(SERVER_KEY)?;
    state.update_config(|c| c.server_url = None)?;
    Ok(())
}

#[tauri::command]
pub async fn suggest_names(
    state: State<'_, AppState>,
    scope: Scope,
    count: usize,
    kind: Option<RunnerKind>,
    // Runner à dupliquer : les noms proposés suivent le sien.
    like: Option<String>,
) -> R<Vec<String>> {
    let cfg = state.config();
    let kind = kind.unwrap_or(RunnerKind::Wsl);
    let mut taken = cfg.taken_names(kind, &scope);
    if let Ok(list) = state.github()?.runners(&scope).await {
        taken.extend(list.into_iter().map(|r| r.name));
    }
    let prefix = match (&like, kind) {
        (Some(name), _) => ops::name_prefix(name),
        (None, RunnerKind::Windows) => &cfg.win_name_prefix,
        (None, RunnerKind::Wsl) => &cfg.wsl_name_prefix,
    };
    Ok(ops::suggest_names(prefix, count.clamp(1, 16), &taken))
}

#[tauri::command]
pub async fn runner_add(
    app: AppHandle,
    state: State<'_, AppState>,
    request: AddRequest,
) -> R<Vec<String>> {
    let _guard = state.op_lock.lock().await;
    state
        .config()
        .check_new_names(request.kind, &request.scope, &request.names)?;
    let gh = state.github()?;
    let ctx = Ctx {
        exec: &state.exec,
        github: &gh,
        cache_dir: state.cache_dir.clone(),
        distro: match request.kind {
            RunnerKind::Wsl => state.distro()?,
            RunnerKind::Windows => String::new(),
        },
    };
    let emit = |p: Progress| {
        let _ = app.emit("operation:progress", p);
    };
    let elevator = state.elevator(&app);
    let (added, err) = match request.kind {
        RunnerKind::Wsl => ops::add_wsl_runners(&ctx, &request, &emit).await,
        RunnerKind::Windows => {
            let win = WinCtx {
                elevator: &elevator,
                secrets: state.secrets.as_ref(),
            };
            ops::add_windows_runners(&ctx, &win, &request, &emit).await
        }
    };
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
        distro: match runner.kind {
            RunnerKind::Wsl => state.distro()?,
            RunnerKind::Windows => String::new(),
        },
    };
    let emit = |p: Progress| {
        let _ = app.emit("operation:progress", p);
    };
    match runner.kind {
        RunnerKind::Wsl => ops::remove_wsl_runner(&ctx, &runner, &emit).await?,
        RunnerKind::Windows => {
            let elevator = state.elevator(&app);
            let win = WinCtx {
                elevator: &elevator,
                secrets: state.secrets.as_ref(),
            };
            ops::remove_windows_runner(&ctx, &win, &runner, &emit).await?
        }
    }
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
    match runner.kind {
        RunnerKind::Wsl => {
            wsl::service_ctl(&state.exec, &state.distro()?, &runner.service, action).await?
        }
        RunnerKind::Windows => win_service_ctl(runner.service, action).await?,
    }
    Ok(())
}

async fn win_service_ctl(service: String, action: ServiceAction) -> runnerdeck_core::Result<()> {
    tokio::task::spawn_blocking(move || winrunner::service_ctl(&service, action))
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?
}

/// Démarre ou arrête tous les runners locaux (WSL et Windows).
pub async fn service_all(state: &AppState, action: ServiceAction) -> runnerdeck_core::Result<()> {
    let cfg = state.config();
    let mut first_err = None;
    // Runners WSL : un seul appel à `wsl.exe` pour tous.
    let wsl_services: Vec<String> = cfg
        .runners
        .iter()
        .filter(|r| r.kind == RunnerKind::Wsl)
        .map(|r| r.service.clone())
        .collect();
    if let (Some(distro), false) = (&cfg.wsl_distro, wsl_services.is_empty()) {
        if let Err(e) = wsl::services_ctl(&state.exec, distro, &wsl_services, action).await {
            first_err.get_or_insert(e);
        }
    }
    for r in cfg.runners.iter().filter(|r| r.kind == RunnerKind::Windows) {
        if let Err(e) = win_service_ctl(r.service.clone(), action).await {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

#[tauri::command]
pub async fn runners_service_all(state: State<'_, AppState>, action: ServiceAction) -> R<()> {
    Ok(service_all(&state, action).await?)
}

/// Libère de l'espace pour les runners WSL : Docker (conteneurs arrêtés, images inutilisées et
/// cache de build de plus d'une semaine) et anciens journaux. Avec `include_work`, vide aussi les
/// dossiers de travail des runners WSL libres, en les arrêtant le temps du nettoyage.
#[tauri::command]
pub async fn disk_cleanup(
    app: AppHandle,
    state: State<'_, AppState>,
    include_work: bool,
) -> R<String> {
    let distro = state.distro()?;
    let _guard = state.op_lock.lock().await;
    let mut report = wsl::cleanup(&state.exec, &distro).await?;
    if include_work {
        let cfg = state.config();
        let views = collect_runners(&state).await?;
        let idle: Vec<_> = views
            .iter()
            .filter(|v| v.local && v.status == Status::Idle)
            .filter_map(|v| cfg.find(&v.scope, &v.name))
            .filter(|r| r.kind == RunnerKind::Wsl)
            .collect();
        let services: Vec<String> = idle.iter().map(|r| r.service.clone()).collect();
        let dirs: Vec<String> = idle.iter().map(|r| r.dir.clone()).collect();
        if services.is_empty() {
            report.push_str("\nDossiers de travail : aucun runner WSL libre en ce moment.");
        } else {
            wsl::services_ctl(&state.exec, &distro, &services, ServiceAction::Stop).await?;
            let cleaned = wsl::clean_work(&state.exec, &distro, &dirs).await;
            // On relance les runners même si le nettoyage a échoué.
            let restarted =
                wsl::services_ctl(&state.exec, &distro, &services, ServiceAction::Start).await;
            report.push('\n');
            report.push_str(&cleaned?);
            restarted?;
        }
    }
    state.update_config(|c| c.last_cleanup = Some(crate::refresh::now_unix()))?;
    tracing::info!("nettoyage :\n{report}");
    drop(_guard);
    let _ = crate::refresh::refresh_now(&app).await;
    Ok(report)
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
    match runner.kind {
        RunnerKind::Wsl => {
            Ok(wsl::service_logs(&state.exec, &state.distro()?, &runner.service, lines).await?)
        }
        RunnerKind::Windows => {
            let dir = std::path::PathBuf::from(&runner.dir);
            Ok(
                tokio::task::spawn_blocking(move || winrunner::log_tail(&dir, lines as usize))
                    .await
                    .map_err(|e| Error::Invalid(e.to_string()))??,
            )
        }
    }
}

/// Prérequis des runners Windows : compte de service et outils des jobs.
#[derive(Serialize)]
pub struct WinPrereqs {
    supported: bool,
    account: bool,
    tools: ToolsStatus,
}

async fn win_prereqs(state: &AppState) -> WinPrereqs {
    WinPrereqs {
        supported: cfg!(windows),
        account: winrunner::account_exists(&state.exec).await
            && matches!(
                state.secrets.get(winrunner::ACCOUNT_PASSWORD_KEY),
                Ok(Some(_))
            ),
        tools: wintools::status(&state.exec).await,
    }
}

#[tauri::command]
pub async fn windows_prereqs(state: State<'_, AppState>) -> R<WinPrereqs> {
    Ok(win_prereqs(&state).await)
}

/// Crée le compte gh-runner et installe les outils demandés, en une seule demande UAC.
/// Les runners Windows existants sont ensuite mis à jour (PATH) et redémarrés.
#[tauri::command]
pub async fn windows_setup(
    app: AppHandle,
    state: State<'_, AppState>,
    account: bool,
    tools: Vec<Tool>,
) -> R<WinPrereqs> {
    let _guard = state.op_lock.lock().await;
    let mut ops = Vec::new();
    // Les outils donnent des droits à gh-runner : le compte doit exister avant eux.
    let account_ready = winrunner::account_exists(&state.exec).await
        && matches!(
            state.secrets.get(winrunner::ACCOUNT_PASSWORD_KEY),
            Ok(Some(_))
        );
    if account || (!tools.is_empty() && !account_ready) {
        winrunner::ensure_password(state.secrets.as_ref())?;
        ops.push(HelperOp::EnsureAccount);
    }
    for t in &tools {
        match t {
            Tool::Node => ops.push(HelperOp::InstallNode),
            Tool::BuildTools => ops.push(HelperOp::InstallBuildTools),
            Tool::Rust => {
                let client = GitHub::plain_client();
                let (installer, sha256) =
                    wintools::download_rustup(&client, &state.cache_dir).await?;
                ops.push(HelperOp::InstallRust { installer, sha256 });
            }
        }
    }
    if !ops.is_empty() {
        let request = HelperRequest {
            user_sid: winrunner::current_user_sid(&state.exec).await?,
            ops,
        };
        use runnerdeck_core::winrunner::Elevator;
        state.elevator(&app).run(&request).await?;
    }
    if !tools.is_empty() {
        let cfg = state.config();
        for r in cfg.runners.iter().filter(|r| r.kind == RunnerKind::Windows) {
            let dir = std::path::PathBuf::from(&r.dir);
            if let Err(e) = wintools::write_runner_env(&state.exec, &dir).await {
                tracing::warn!(runner = %r.name, "PATH non mis à jour : {}", redact(&e.to_string()));
                continue;
            }
            let _ = win_service_ctl(r.service.clone(), ServiceAction::Stop).await;
            for _ in 0..30 {
                let svc = vec![r.service.clone()];
                let running =
                    tokio::task::spawn_blocking(move || winrunner::services_running(&svc))
                        .await
                        .unwrap_or_default();
                if !running.first().copied().unwrap_or(false) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            let _ = win_service_ctl(r.service.clone(), ServiceAction::Start).await;
        }
    }
    Ok(win_prereqs(&state).await)
}
