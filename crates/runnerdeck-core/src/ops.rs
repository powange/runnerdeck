//! Opérations de bout en bout : ajouter et supprimer des runners (WSL et Windows), avec suivi de
//! progression.

use crate::exec::Exec;
use crate::github::{GitHub, Scope};
use crate::inventory::{LocalRunner, RunnerKind};
use crate::package::{self, Platform};
use crate::redact::redact;
use crate::secrets::SecretStore;
use crate::winrunner::{self, Elevator, HelperOp, HelperRequest};
use crate::wsl;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Running,
    Done,
    Failed,
}

/// Une ligne de progression, affichée telle quelle dans l'assistant. Jamais de secret dedans.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Progress {
    pub step: String,
    pub label: String,
    pub state: StepState,
    pub detail: Option<String>,
}

pub type ProgressFn<'a> = &'a (dyn Fn(Progress) + Send + Sync);

struct Reporter<'a>(ProgressFn<'a>);

impl Reporter<'_> {
    fn start(&self, step: &str, label: &str) {
        (self.0)(Progress {
            step: step.into(),
            label: label.into(),
            state: StepState::Running,
            detail: None,
        });
    }
    fn done(&self, step: &str, label: &str) {
        (self.0)(Progress {
            step: step.into(),
            label: label.into(),
            state: StepState::Done,
            detail: None,
        });
    }
    fn failed(&self, step: &str, label: &str, e: &Error) {
        (self.0)(Progress {
            step: step.into(),
            label: label.into(),
            state: StepState::Failed,
            detail: Some(redact(&e.to_string())),
        });
    }
    async fn run<T>(
        &self,
        step: &str,
        label: &str,
        f: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        self.start(step, label);
        match f.await {
            Ok(v) => {
                self.done(step, label);
                Ok(v)
            }
            Err(e) => {
                self.failed(step, label, &e);
                Err(e)
            }
        }
    }
}

pub struct Ctx<'a> {
    pub exec: &'a dyn Exec,
    pub github: &'a GitHub,
    /// Dossier de cache des archives (côté Windows).
    pub cache_dir: PathBuf,
    pub distro: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddRequest {
    #[serde(default = "default_kind")]
    pub kind: RunnerKind,
    pub scope: Scope,
    pub names: Vec<String>,
    pub labels: Vec<String>,
}

fn default_kind() -> RunnerKind {
    RunnerKind::Wsl
}

/// Propose `count` noms libres de la forme `prefix-N`.
pub fn suggest_names(prefix: &str, count: usize, taken: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut n = 1;
    while out.len() < count {
        let name = format!("{prefix}-{n}");
        if !taken.contains(&name) {
            out.push(name);
        }
        n += 1;
    }
    out
}

/// Préfixe à réutiliser pour les copies d'un runner : `pc-wsl-1` donne `pc-wsl`.
pub fn name_prefix(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((prefix, n))
            if !prefix.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) =>
        {
            prefix
        }
        _ => name,
    }
}

/// Ajoute des runners Linux WSL. Chaque runner ajouté avec succès est renvoyé, même si un
/// suivant échoue ; un runner en échec est nettoyé (service, enregistrement, dossier).
pub async fn add_wsl_runners(
    ctx: &Ctx<'_>,
    req: &AddRequest,
    progress: ProgressFn<'_>,
) -> (Vec<LocalRunner>, Option<Error>) {
    let rep = Reporter(progress);
    let mut added = Vec::new();

    for n in &req.names {
        if let Err(e) = wsl::validate_name(n) {
            return (added, Some(e));
        }
    }
    if let Err(e) = wsl::validate_labels(&req.labels) {
        return (added, Some(e));
    }

    let archive = match rep
        .run(
            "download",
            "Téléchargement de actions/runner et vérification SHA-256",
            async {
                let release = ctx.github.latest_runner_release().await?;
                let asset = package::find_asset(&release, Platform::LinuxX64)?;
                let sha = package::expected_sha256(&release, Platform::LinuxX64)?;
                let dest = ctx.cache_dir.join(&asset.name);
                package::download_verified(
                    &ctx.github.download_client(),
                    &asset.browser_download_url,
                    &sha,
                    &dest,
                )
                .await
            },
        )
        .await
    {
        Ok(p) => p,
        Err(e) => return (added, Some(e)),
    };
    let archive = archive.to_string_lossy().into_owned();

    for name in &req.names {
        let dir = match wsl::runner_dir(name) {
            Ok(d) => d,
            Err(e) => return (added, Some(e)),
        };
        let result: Result<String> = async {
            rep.run(
                &format!("{name}:extract"),
                &format!("{name} : installation des fichiers"),
                wsl::extract(ctx.exec, &ctx.distro, &archive, &dir),
            )
            .await?;
            rep.run(
                &format!("{name}:config"),
                &format!("{name} : enregistrement auprès de GitHub"),
                async {
                    // Jeton demandé juste avant usage : il expire au bout d'une heure.
                    let token = ctx.github.registration_token(&req.scope).await?;
                    wsl::configure(
                        ctx.exec,
                        &ctx.distro,
                        &dir,
                        &req.scope.html_url(),
                        name,
                        &req.labels,
                        &token,
                    )
                    .await
                },
            )
            .await?;
            rep.run(
                &format!("{name}:service"),
                &format!("{name} : installation du service systemd"),
                wsl::install_service(ctx.exec, &ctx.distro, &dir),
            )
            .await
        }
        .await;

        match result {
            Ok(service) => added.push(LocalRunner {
                name: name.clone(),
                kind: RunnerKind::Wsl,
                scope: req.scope.clone(),
                labels: req.labels.clone(),
                dir,
                service,
            }),
            Err(e) => {
                rep.start(&format!("{name}:rollback"), &format!("{name} : annulation"));
                let _ = cleanup(ctx, &req.scope, name, &dir).await;
                rep.done(&format!("{name}:rollback"), &format!("{name} : annulation"));
                return (added, Some(e));
            }
        }
    }
    (added, None)
}

/// Désinstalle le service, désenregistre (ou supprime via l'API en repli), puis efface le dossier.
async fn cleanup(ctx: &Ctx<'_>, scope: &Scope, name: &str, dir: &str) -> Result<()> {
    let _ = wsl::uninstall_service(ctx.exec, &ctx.distro, dir).await;
    let unconfigured = match ctx.github.remove_token(scope).await {
        Ok(token) => wsl::unconfigure(ctx.exec, &ctx.distro, dir, &token)
            .await
            .is_ok(),
        Err(_) => false,
    };
    if !unconfigured {
        if let Ok(list) = ctx.github.runners(scope).await {
            if let Some(r) = list.iter().find(|r| r.name == name) {
                ctx.github.delete_runner(scope, r.id).await?;
            }
        }
    }
    wsl::delete_dir(ctx.exec, &ctx.distro, dir).await
}

/// Supprime proprement un runner WSL : arrêt et suppression du service, désenregistrement, fichiers.
pub async fn remove_wsl_runner(
    ctx: &Ctx<'_>,
    runner: &LocalRunner,
    progress: ProgressFn<'_>,
) -> Result<()> {
    let rep = Reporter(progress);
    let name = &runner.name;
    rep.run(
        "service",
        &format!("{name} : arrêt et suppression du service"),
        wsl::uninstall_service(ctx.exec, &ctx.distro, &runner.dir),
    )
    .await?;
    rep.run(
        "unregister",
        &format!("{name} : désenregistrement auprès de GitHub"),
        async {
            let via_config = async {
                let token = ctx.github.remove_token(&runner.scope).await?;
                wsl::unconfigure(ctx.exec, &ctx.distro, &runner.dir, &token).await
            }
            .await;
            if via_config.is_ok() {
                return Ok(());
            }
            // Repli : suppression par l'API si le runner existe encore chez GitHub.
            let list = ctx.github.runners(&runner.scope).await?;
            match list.iter().find(|r| &r.name == name) {
                Some(r) => ctx.github.delete_runner(&runner.scope, r.id).await,
                None => Ok(()),
            }
        },
    )
    .await?;
    rep.run(
        "files",
        &format!("{name} : suppression des fichiers"),
        wsl::delete_dir(ctx.exec, &ctx.distro, &runner.dir),
    )
    .await
}

/// Ce qu'il faut pour les runners Windows, en plus du contexte commun.
pub struct WinCtx<'a> {
    pub elevator: &'a dyn Elevator,
    pub secrets: &'a dyn SecretStore,
}

/// Runner Windows extrait et enregistré, en attente de son service.
struct Prepared {
    name: String,
    dir: PathBuf,
    service: String,
}

async fn extract_blocking(archive: PathBuf, dir: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || winrunner::extract_zip(&archive, &dir))
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?
}

async fn remove_dir_blocking(dir: PathBuf) -> Result<()> {
    winrunner::check_dir(&dir)?;
    tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::Io(e)),
        _ => Ok(()),
    })
    .await
    .map_err(|e| Error::Invalid(e.to_string()))?
}

/// Désenregistre un runner Windows (sans élévation) ; repli sur l'API si `remove` échoue.
async fn unregister_windows(ctx: &Ctx<'_>, scope: &Scope, name: &str, dir: &Path) -> Result<()> {
    let via_config = async {
        let token = ctx.github.remove_token(scope).await?;
        winrunner::unconfigure(ctx.exec, dir, &token).await
    }
    .await;
    if via_config.is_ok() {
        return Ok(());
    }
    let list = ctx.github.runners(scope).await?;
    match list.iter().find(|r| r.name == name) {
        Some(r) => ctx.github.delete_runner(scope, r.id).await,
        None => Ok(()),
    }
}

/// Ajoute des runners Windows natifs. Tout ce qui demande l'élévation (compte `gh-runner`,
/// services) est fait en un seul lot, donc une seule demande UAC.
pub async fn add_windows_runners(
    ctx: &Ctx<'_>,
    win: &WinCtx<'_>,
    req: &AddRequest,
    progress: ProgressFn<'_>,
) -> (Vec<LocalRunner>, Option<Error>) {
    let rep = Reporter(progress);
    let mut prepared: Vec<Prepared> = Vec::new();

    if let Err(e) = wsl::validate_labels(&req.labels) {
        return (Vec::new(), Some(e));
    }
    let mut dirs = Vec::new();
    for n in &req.names {
        match winrunner::runner_dir(&req.scope, n).and_then(|d| {
            winrunner::check_dir(&d)?;
            Ok(d)
        }) {
            Ok(d) => dirs.push(d),
            Err(e) => return (Vec::new(), Some(e)),
        }
    }

    let setup = rep
        .run(
            "prepare",
            "Préparation (compte de service, archive Windows)",
            async {
                let sid = winrunner::current_user_sid(ctx.exec).await?;
                winrunner::ensure_password(win.secrets)?;
                let release = ctx.github.latest_runner_release().await?;
                let asset = package::find_asset(&release, Platform::WinX64)?;
                let sha = package::expected_sha256(&release, Platform::WinX64)?;
                let dest = ctx.cache_dir.join(&asset.name);
                let archive = package::download_verified(
                    &ctx.github.download_client(),
                    &asset.browser_download_url,
                    &sha,
                    &dest,
                )
                .await?;
                Ok((sid, archive))
            },
        )
        .await;
    let (user_sid, archive) = match setup {
        Ok(v) => v,
        Err(e) => return (Vec::new(), Some(e)),
    };

    let mut failure = None;
    for (name, dir) in req.names.iter().zip(dirs) {
        if dir.exists() {
            failure = Some(Error::Invalid(format!(
                "le dossier {} existe déjà",
                dir.display()
            )));
            break;
        }
        let result: Result<()> = async {
            rep.run(
                &format!("{name}:extract"),
                &format!("{name} : installation des fichiers"),
                extract_blocking(archive.clone(), dir.clone()),
            )
            .await?;
            rep.run(
                &format!("{name}:config"),
                &format!("{name} : enregistrement auprès de GitHub"),
                async {
                    let token = ctx.github.registration_token(&req.scope).await?;
                    winrunner::configure(
                        ctx.exec,
                        &dir,
                        &req.scope.html_url(),
                        name,
                        &req.labels,
                        &token,
                    )
                    .await?;
                    // PATH et variables des outils partagés, lus par le runner à son démarrage.
                    crate::wintools::write_runner_env(ctx.exec, &dir).await
                },
            )
            .await
        }
        .await;
        match result {
            Ok(()) => prepared.push(Prepared {
                name: name.clone(),
                service: winrunner::service_name(&req.scope, name),
                dir,
            }),
            Err(e) => {
                rep.start(&format!("{name}:rollback"), &format!("{name} : annulation"));
                let _ = unregister_windows(ctx, &req.scope, name, &dir).await;
                let _ = remove_dir_blocking(dir).await;
                rep.done(&format!("{name}:rollback"), &format!("{name} : annulation"));
                failure = Some(e);
                break;
            }
        }
    }

    if prepared.is_empty() {
        return (Vec::new(), failure);
    }

    let mut ops = vec![HelperOp::EnsureAccount];
    ops.extend(prepared.iter().map(|p| HelperOp::InstallService {
        service: p.service.clone(),
        display_name: format!("GitHub Actions Runner ({})", p.name),
        dir: p.dir.clone(),
    }));
    let request = HelperRequest {
        user_sid: user_sid.clone(),
        ops,
    };
    let services = rep
        .run(
            "services",
            "Installation des services Windows (autorisation administrateur)",
            async {
                request.validate()?;
                win.elevator.run(&request).await
            },
        )
        .await;

    if let Err(e) = services {
        rep.start("rollback", "Annulation");
        // Services éventuellement créés avant l'échec : suppression en un second lot élevé.
        let leftovers: Vec<HelperOp> = prepared
            .iter()
            .filter(|p| winrunner::service_exists(&p.service))
            .map(|p| HelperOp::UninstallService {
                service: p.service.clone(),
            })
            .collect();
        if !leftovers.is_empty() {
            let _ = win
                .elevator
                .run(&HelperRequest {
                    user_sid,
                    ops: leftovers,
                })
                .await;
        }
        for p in &prepared {
            let _ = unregister_windows(ctx, &req.scope, &p.name, &p.dir).await;
            let _ = remove_dir_blocking(p.dir.clone()).await;
        }
        rep.done("rollback", "Annulation");
        return (Vec::new(), Some(e));
    }

    let added = prepared
        .into_iter()
        .map(|p| LocalRunner {
            name: p.name,
            kind: RunnerKind::Windows,
            scope: req.scope.clone(),
            labels: req.labels.clone(),
            dir: p.dir.to_string_lossy().into_owned(),
            service: p.service,
        })
        .collect();
    (added, failure)
}

/// Supprime un runner Windows : arrêt du service, désenregistrement (sans élévation), puis
/// suppression du service et du dossier (une demande UAC).
pub async fn remove_windows_runner(
    ctx: &Ctx<'_>,
    win: &WinCtx<'_>,
    runner: &LocalRunner,
    progress: ProgressFn<'_>,
) -> Result<()> {
    let rep = Reporter(progress);
    let name = &runner.name;
    let dir = PathBuf::from(&runner.dir);
    winrunner::check_dir(&dir)?;
    winrunner::check_service(&runner.service)?;
    rep.run("stop", &format!("{name} : arrêt du service"), async {
        if winrunner::service_exists(&runner.service) {
            let _ = winrunner::service_ctl(&runner.service, wsl::ServiceAction::Stop);
            for _ in 0..30 {
                if !winrunner::services_running(std::slice::from_ref(&runner.service))[0] {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
        Ok(())
    })
    .await?;
    rep.run(
        "unregister",
        &format!("{name} : désenregistrement auprès de GitHub"),
        unregister_windows(ctx, &runner.scope, name, &dir),
    )
    .await?;
    let sid = winrunner::current_user_sid(ctx.exec).await?;
    let request = HelperRequest {
        user_sid: sid,
        ops: vec![
            HelperOp::UninstallService {
                service: runner.service.clone(),
            },
            HelperOp::DeleteDir { dir },
        ],
    };
    rep.run(
        "service",
        &format!("{name} : suppression du service et des fichiers (autorisation administrateur)"),
        async {
            request.validate()?;
            win.elevator.run(&request).await
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms_proposes() {
        let taken = vec!["pc-wsl-1".to_owned(), "pc-wsl-3".to_owned()];
        assert_eq!(
            suggest_names("pc-wsl", 3, &taken),
            vec!["pc-wsl-2", "pc-wsl-4", "pc-wsl-5"]
        );
    }

    #[test]
    fn prefixe_des_copies() {
        assert_eq!(name_prefix("pc-wsl-1"), "pc-wsl");
        assert_eq!(name_prefix("build-12"), "build");
        assert_eq!(name_prefix("monrunner"), "monrunner");
        assert_eq!(name_prefix("pc-wsl"), "pc-wsl");
        assert_eq!(name_prefix("pc-"), "pc-");
        assert_eq!(name_prefix("-1"), "-1");
    }
}
