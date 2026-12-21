//! Runners Windows natifs : dossiers, configuration sans élévation, services, journaux.
//!
//! Répartition des droits :
//! - sans élévation : extraction de l'archive, `Runner.Listener configure/remove` (le jeton passe
//!   par la variable d'environnement `ACTIONS_RUNNER_INPUT_TOKEN`), état, démarrage et arrêt des
//!   services (grâce à l'ACL posée à l'installation), lecture des journaux ;
//! - avec élévation (auxiliaire UAC, voir `winhelper`) : compte `gh-runner`, création et
//!   suppression des services, droits sur les dossiers.

use crate::exec::{run_checked_env, Exec};
use crate::github::Scope;
use crate::wsl::{validate_labels, validate_name, ServiceAction};
use crate::{Error, Result};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Racine des runners Windows : chemin court, pour les builds Rust et Node.
pub const RUNNERS_ROOT: &str = r"C:\actions-runners";
/// Compte local, sans droits admin, sous lequel tournent les services.
pub const SERVICE_ACCOUNT: &str = "gh-runner";
/// Clé du mot de passe de ce compte dans le Gestionnaire d'identification.
pub const ACCOUNT_PASSWORD_KEY: &str = "service-account";

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Dossier d'un runner : `C:\actions-runners\<dépôt>-<nom>`.
pub fn runner_dir(scope: &Scope, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let prefix = match scope {
        Scope::Repo { repo, .. } => slug(repo),
        Scope::Org { org } => slug(org),
    };
    // Chemin court (limite MAX_PATH des outils de build) et nom de dossier valide.
    let prefix: String = prefix.chars().take(30).collect();
    Ok(Path::new(RUNNERS_ROOT).join(format!("{prefix}-{name}")))
}

/// Refuse tout dossier qui n'est pas un sous-dossier direct de la racine des runners.
pub fn check_dir(dir: &Path) -> Result<()> {
    let ok = dir.parent() == Some(Path::new(RUNNERS_ROOT))
        && dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| validate_name(n).is_ok());
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "dossier hors de {RUNNERS_ROOT} : {}",
            dir.display()
        )))
    }
}

/// Nom du service, comme le choisirait `config.cmd --runasservice`.
pub fn service_name(scope: &Scope, name: &str) -> String {
    match scope {
        Scope::Repo { owner, repo } => format!("actions.runner.{owner}-{repo}.{name}"),
        Scope::Org { org } => format!("actions.runner.{org}.{name}"),
    }
}

pub fn check_service(service: &str) -> Result<()> {
    let ok = service.starts_with("actions.runner.")
        && service.len() <= 256
        && service
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "nom de service inattendu : {service}"
        )))
    }
}

/// Ajoute à un descripteur SDDL un ACE qui autorise `sid` à démarrer, arrêter et interroger le service.
pub fn add_user_ace(sddl: &str, sid: &str) -> String {
    let ace = format!("(A;;RPWPLCRC;;;{sid})");
    if sddl.contains(&ace) {
        return sddl.to_owned();
    }
    match sddl.find("S:") {
        Some(i) => format!("{}{ace}{}", &sddl[..i], &sddl[i..]),
        None => format!("{sddl}{ace}"),
    }
}

/// Mot de passe aléatoire pour le compte de service (jamais affiché).
pub fn generate_password() -> Result<SecretString> {
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_.!";
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| Error::Secrets(e.to_string()))?;
    // Garantit les quatre classes de caractères demandées par la politique de mots de passe.
    let mut pw: String = bytes
        .iter()
        .map(|b| CHARS[*b as usize % CHARS.len()] as char)
        .collect();
    pw.push_str("Aa7!");
    Ok(SecretString::from(pw))
}

/// Décompresse l'archive officielle (zip) dans `dir`. Bloquant : à appeler via `spawn_blocking`.
pub fn extract_zip(archive: &Path, dir: &Path) -> Result<()> {
    check_dir(dir)?;
    std::fs::create_dir_all(dir)?;
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| Error::Invalid(format!("archive illisible : {e}")))?;
    zip.extract(dir)
        .map_err(|e| Error::Invalid(format!("extraction impossible : {e}")))?;
    Ok(())
}

fn listener(dir: &Path) -> String {
    dir.join("bin")
        .join("Runner.Listener.exe")
        .to_string_lossy()
        .into_owned()
}

/// Enregistre le runner auprès de GitHub, sans élévation. Le jeton passe par l'environnement.
pub async fn configure(
    exec: &dyn Exec,
    dir: &Path,
    url: &str,
    name: &str,
    labels: &[String],
    token: &SecretString,
) -> Result<()> {
    check_dir(dir)?;
    validate_name(name)?;
    validate_labels(labels)?;
    let args: Vec<String> = [
        "configure",
        "--unattended",
        "--replace",
        "--url",
        url,
        "--name",
        name,
        "--labels",
        &labels.join(","),
        "--work",
        "_work",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    run_checked_env(
        exec,
        &listener(dir),
        &args,
        &[("ACTIONS_RUNNER_INPUT_TOKEN", token)],
    )
    .await?;
    Ok(())
}

/// Désenregistre le runner auprès de GitHub, sans élévation.
pub async fn unconfigure(exec: &dyn Exec, dir: &Path, token: &SecretString) -> Result<()> {
    check_dir(dir)?;
    let args = vec!["remove".to_owned(), "--unattended".to_owned()];
    run_checked_env(
        exec,
        &listener(dir),
        &args,
        &[("ACTIONS_RUNNER_INPUT_TOKEN", token)],
    )
    .await?;
    Ok(())
}

/// Le compte `gh-runner` existe-t-il ? (`net user gh-runner`, sans élévation.)
pub async fn account_exists(exec: &dyn Exec) -> bool {
    matches!(exec.run("net.exe", &["user".into(), SERVICE_ACCOUNT.into()], None).await, Ok(o) if o.success())
}

/// SID de l'utilisateur courant (`whoami /user`), pour l'ACL des services.
pub async fn current_user_sid(exec: &dyn Exec) -> Result<String> {
    let out = crate::exec::run_checked(
        exec,
        "whoami.exe",
        &["/user".into(), "/fo".into(), "csv".into(), "/nh".into()],
        None,
    )
    .await?;
    parse_whoami_sid(&out.stdout_text())
        .ok_or_else(|| Error::Invalid("SID introuvable dans la sortie de whoami".into()))
}

fn parse_whoami_sid(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| {
            l.rsplit(',')
                .next()
                .map(|s| s.trim().trim_matches('"').to_owned())
        })
        .filter(|s| s.starts_with("S-1-"))
}

/// Dernières lignes du journal le plus récent du runner (`_diag/Runner_*.log`).
pub fn log_tail(dir: &Path, lines: usize) -> Result<String> {
    check_dir(dir)?;
    let diag = dir.join("_diag");
    let newest = std::fs::read_dir(&diag)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("Runner_"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    let Some(entry) = newest else {
        return Ok("Aucun journal pour l'instant.".into());
    };
    let text = String::from_utf8_lossy(&std::fs::read(entry.path())?).into_owned();
    let tail: Vec<&str> = text.lines().rev().take(lines.clamp(10, 2000)).collect();
    Ok(crate::redact::redact(
        &tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
    ))
}

/// Opérations qui demandent l'élévation, exécutées par l'auxiliaire en un seul lot (une seule UAC).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperOp {
    /// Crée ou met à jour le compte `gh-runner` (mot de passe lu dans le Gestionnaire
    /// d'identification), lui donne le droit « ouvrir une session en tant que service » et lui
    /// refuse l'ouverture de session interactive.
    EnsureAccount,
    /// Crée le service, donne au compte les droits sur le dossier, autorise l'utilisateur
    /// à démarrer et arrêter le service, puis le démarre.
    InstallService {
        service: String,
        display_name: String,
        dir: PathBuf,
    },
    UninstallService {
        service: String,
    },
    DeleteDir {
        dir: PathBuf,
    },
    /// Node.js LTS pour toute la machine (winget).
    InstallNode,
    /// Outils de compilation C++ de Visual Studio (winget), nécessaires à Rust sous Windows.
    InstallBuildTools,
    /// Rust (rustup) dans le dossier partagé des outils ; l'installeur est revérifié avant usage.
    InstallRust {
        installer: PathBuf,
        sha256: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelperRequest {
    /// SID de l'utilisateur qui pilote l'appli (autorisé à démarrer et arrêter les services).
    pub user_sid: String,
    pub ops: Vec<HelperOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelperResult {
    pub ok: bool,
    pub error: Option<String>,
}

impl HelperRequest {
    /// Valide toutes les entrées avant d'agir : l'auxiliaire tourne avec des droits admin.
    pub fn validate(&self) -> Result<()> {
        if !self.user_sid.starts_with("S-1-")
            || !self
                .user_sid
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == 'S')
        {
            return Err(Error::Invalid("SID invalide".into()));
        }
        for op in &self.ops {
            match op {
                HelperOp::EnsureAccount => {}
                HelperOp::InstallService {
                    service,
                    display_name,
                    dir,
                } => {
                    check_service(service)?;
                    check_dir(dir)?;
                    if display_name.len() > 256 || display_name.contains(['"', '\n', '\r']) {
                        return Err(Error::Invalid("nom affiché invalide".into()));
                    }
                }
                HelperOp::UninstallService { service } => check_service(service)?,
                HelperOp::DeleteDir { dir } => check_dir(dir)?,
                HelperOp::InstallNode | HelperOp::InstallBuildTools => {}
                HelperOp::InstallRust { installer, sha256 } => {
                    let name_ok =
                        installer.file_name().and_then(|n| n.to_str()) == Some("rustup-init.exe");
                    let sha_ok =
                        sha256.len() == 64 && sha256.chars().all(|c| c.is_ascii_hexdigit());
                    if !name_ok || !sha_ok {
                        return Err(Error::Invalid("installeur Rust invalide".into()));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Lancement de l'auxiliaire élevé ; implémenté par l'appli (ShellExecute « runas »).
#[async_trait::async_trait]
pub trait Elevator: Send + Sync {
    async fn run(&self, request: &HelperRequest) -> Result<()>;
}

/// État (démarré ou non) des services Windows, dans l'ordre donné. Sans élévation.
pub fn services_running(services: &[String]) -> Vec<bool> {
    #[cfg(windows)]
    {
        services
            .iter()
            .map(|s| crate::winhelper::service_running(s).unwrap_or(false))
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![false; services.len()]
    }
}

/// Le service existe-t-il ? Sans élévation.
pub fn service_exists(service: &str) -> bool {
    #[cfg(windows)]
    {
        crate::winhelper::service_running(service).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = service;
        false
    }
}

/// S'assure qu'un mot de passe du compte de service est enregistré ; en crée un sinon.
pub fn ensure_password(store: &dyn crate::secrets::SecretStore) -> Result<()> {
    if store.get(ACCOUNT_PASSWORD_KEY)?.is_none() {
        store.set(ACCOUNT_PASSWORD_KEY, &generate_password()?)?;
    }
    Ok(())
}

/// Démarre ou arrête un service Windows. Sans élévation grâce à l'ACL posée à l'installation.
pub fn service_ctl(service: &str, action: ServiceAction) -> Result<()> {
    check_service(service)?;
    #[cfg(windows)]
    {
        crate::winhelper::service_ctl(service, action)
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err(Error::Invalid(
            "services Windows indisponibles sur ce système".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::mock::MockExec;

    fn scope() -> Scope {
        Scope::Repo {
            owner: "powange".into(),
            repo: "outil-rust".into(),
        }
    }

    #[test]
    fn dossiers_et_services() {
        let d = runner_dir(&scope(), "pc-win-1").unwrap();
        assert_eq!(
            d,
            Path::new(r"C:\actions-runners").join("outil-rust-pc-win-1")
        );
        assert_eq!(
            service_name(&scope(), "pc-win-1"),
            "actions.runner.powange-outil-rust.pc-win-1"
        );
        assert!(check_dir(Path::new(r"C:\Windows")).is_err());
        assert!(runner_dir(&scope(), "..").is_err());
    }

    #[test]
    fn ace_ajoute_avant_la_sacl() {
        let sddl = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)";
        let out = add_user_ace(sddl, "S-1-5-21-1-2-3-1001");
        assert!(out.contains("(A;;RPWPLCRC;;;S-1-5-21-1-2-3-1001)S:(AU"));
        assert_eq!(add_user_ace(&out, "S-1-5-21-1-2-3-1001"), out);
        assert_eq!(
            add_user_ace("D:(A;;CC;;;SY)", "S-1-5-1"),
            "D:(A;;CC;;;SY)(A;;RPWPLCRC;;;S-1-5-1)"
        );
    }

    #[test]
    fn mot_de_passe() {
        use secrecy::ExposeSecret;
        let a = generate_password().unwrap();
        let b = generate_password().unwrap();
        assert_ne!(a.expose_secret(), b.expose_secret());
        assert!(a.expose_secret().len() >= 36);
    }

    #[test]
    fn sid_whoami() {
        assert_eq!(
            parse_whoami_sid("\"obsidian\\\\pierre\",\"S-1-5-21-1-2-3-1001\"\r\n").as_deref(),
            Some("S-1-5-21-1-2-3-1001")
        );
    }

    #[test]
    fn validation_des_requetes() {
        let ok = HelperRequest {
            user_sid: "S-1-5-21-1-1001".into(),
            ops: vec![
                HelperOp::EnsureAccount,
                HelperOp::InstallService {
                    service: service_name(&scope(), "pc-win-1"),
                    display_name: "GitHub Actions Runner (pc-win-1)".into(),
                    dir: runner_dir(&scope(), "pc-win-1").unwrap(),
                },
            ],
        };
        assert!(ok.validate().is_ok());
        let bad = HelperRequest {
            user_sid: ok.user_sid.clone(),
            ops: vec![HelperOp::DeleteDir {
                dir: PathBuf::from(r"C:\Windows"),
            }],
        };
        assert!(bad.validate().is_err());
    }

    #[tokio::test]
    async fn le_jeton_passe_par_l_environnement() {
        let m = MockExec::new(|_| MockExec::ok(""));
        let token = SecretString::from("AABBCCDDEEFFGGHHIIJJKKLLMM123".to_owned());
        let dir = runner_dir(&scope(), "pc-win-1").unwrap();
        configure(
            &m,
            &dir,
            "https://github.com/powange/outil-rust",
            "pc-win-1",
            &["pc".into(), "windows".into()],
            &token,
        )
        .await
        .unwrap();
        unconfigure(&m, &dir, &token).await.unwrap();
        for c in m.calls() {
            assert!(c.args.iter().all(|a| !a.contains("AABBCCDDEEFF")));
            assert_eq!(
                c.env,
                vec![(
                    "ACTIONS_RUNNER_INPUT_TOKEN".to_owned(),
                    "AABBCCDDEEFFGGHHIIJJKKLLMM123".to_owned()
                )]
            );
            assert!(c.program.ends_with("Runner.Listener.exe"));
        }
    }
}
