//! Opérations de bout en bout : ajouter et supprimer des runners WSL, avec suivi de progression.

use crate::exec::Exec;
use crate::github::{GitHub, Scope};
use crate::inventory::{LocalRunner, RunnerKind};
use crate::package::{self, Platform};
use crate::redact::redact;
use crate::wsl;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
    pub scope: Scope,
    pub names: Vec<String>,
    pub labels: Vec<String>,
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
}
