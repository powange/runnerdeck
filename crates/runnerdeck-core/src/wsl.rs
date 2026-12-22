//! Pilotage de WSL via `wsl.exe` : distributions, prérequis, installation et services systemd.
//!
//! Toutes les commandes passent par `wsl.exe --exec` (sans shell intermédiaire côté Windows) et
//! les valeurs variables sont transmises en arguments positionnels de `bash -c`, jamais
//! interpolées dans le script. Les jetons passent uniquement par l'entrée standard.

use crate::exec::{run_checked, run_checked_timeout, Exec, Output, DEFAULT_TIMEOUT, LONG_TIMEOUT};
use crate::inventory::DockerMode;
use crate::{Error, Result};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const WSL: &str = "wsl.exe";
/// Utilisateur Linux qui exécute les runners.
pub const RUNNER_USER: &str = "runner";
/// Dossier racine des runners dans la distribution.
pub const RUNNERS_ROOT: &str = "/opt/actions-runners";

fn args(
    distro: &str,
    user: &str,
    cd: Option<&str>,
    script: &str,
    positional: &[&str],
) -> Vec<String> {
    let mut a: Vec<String> = vec!["-d".into(), distro.into(), "-u".into(), user.into()];
    if let Some(dir) = cd {
        a.push("--cd".into());
        a.push(dir.into());
    }
    a.extend([
        "--exec".into(),
        "bash".into(),
        "-c".into(),
        script.into(),
        "bash".into(),
    ]);
    a.extend(positional.iter().map(|s| (*s).to_owned()));
    a
}

async fn bash(
    exec: &dyn Exec,
    distro: &str,
    user: &str,
    cd: Option<&str>,
    script: &str,
    positional: &[&str],
    stdin: Option<&[u8]>,
) -> Result<Output> {
    bash_t(
        exec,
        distro,
        user,
        cd,
        script,
        positional,
        stdin,
        DEFAULT_TIMEOUT,
    )
    .await
}

/// Comme `bash`, avec un délai choisi (opérations longues : apt, téléchargements, enregistrement).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn bash_t(
    exec: &dyn Exec,
    distro: &str,
    user: &str,
    cd: Option<&str>,
    script: &str,
    positional: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output> {
    let a = args(distro, user, cd, script, positional);
    match run_checked_timeout(exec, WSL, &a, stdin, timeout).await {
        // Le service WSL ne répond pas toujours du premier coup (réveil de la VM, appels simultanés) :
        // une seconde tentative après une courte pause suffit en général.
        Err(Error::Command { stderr, .. }) if is_wsl_service_hiccup(&stderr) => {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            run_checked_timeout(exec, WSL, &a, stdin, timeout).await.map_err(|e| match e {
                Error::Command { stderr, .. } if is_wsl_service_hiccup(&stderr) => Error::Wsl(
                    "le service WSL ne répond pas. Ferme les terminaux WSL bloqués ou lance « wsl --shutdown », puis réessaie.".into(),
                ),
                e => e,
            })
        }
        r => r,
    }
}

/// Erreurs du service WSL lui-même (pas du script) : délai dépassé, service indisponible.
fn is_wsl_service_hiccup(stderr: &str) -> bool {
    stderr.contains("Wsl/Service")
        || stderr.contains("WSAETIMEDOUT")
        || stderr.contains("E_UNEXPECTED")
}

pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "nom de runner invalide : « {name} »"
        )))
    }
}

pub fn validate_labels(labels: &[String]) -> Result<()> {
    for l in labels {
        let ok = !l.is_empty()
            && l.len() <= 64
            && l.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !ok {
            return Err(Error::Invalid(format!("étiquette invalide : « {l} »")));
        }
    }
    Ok(())
}

/// Dossier d'un runner ; refuse tout ce qui sortirait de la racine.
pub fn runner_dir(name: &str) -> Result<String> {
    validate_name(name)?;
    Ok(format!("{RUNNERS_ROOT}/{name}"))
}

pub(crate) fn check_dir(dir: &str) -> Result<()> {
    let inner = dir.strip_prefix(&format!("{RUNNERS_ROOT}/")).unwrap_or("");
    validate_name(inner)
        .map_err(|_| Error::Invalid(format!("dossier hors de {RUNNERS_ROOT} : {dir}")))
}

pub(crate) fn check_service(service: &str) -> Result<()> {
    let ok = service.starts_with("actions.runner.")
        && service.ends_with(".service")
        && service
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "nom de service inattendu : {service}"
        )))
    }
}

/// Distributions installées.
pub async fn distros(exec: &dyn Exec) -> Result<Vec<String>> {
    let out = run_checked(exec, WSL, &["-l".into(), "-q".into()], None).await?;
    Ok(out
        .stdout_text()
        .lines()
        .map(|l| {
            l.trim_matches(|c: char| c.is_whitespace() || c == '\0')
                .to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Prereqs {
    /// systemd est le processus 1 (`systemd=true` dans /etc/wsl.conf).
    pub systemd: bool,
    /// Docker Engine est installé (`dockerd` présent).
    pub docker_installed: bool,
    /// Le service docker est actif.
    pub docker: bool,
    /// L'utilisateur `runner` existe.
    pub runner_user: bool,
    /// `runner` est membre du groupe docker.
    pub runner_in_docker_group: bool,
    /// `docker info` répond pour l'utilisateur `runner` (Docker Engine ou Docker Desktop).
    pub docker_usable: bool,
}

impl Prereqs {
    /// Prérequis remplis pour le Docker choisi dans les réglages.
    pub fn ready(&self, mode: DockerMode) -> bool {
        let docker = match mode {
            DockerMode::Engine => {
                self.docker_installed && self.docker && self.runner_in_docker_group
            }
            DockerMode::Desktop => self.docker_usable,
        };
        self.systemd && self.runner_user && docker
    }
}

const PREREQS_SCRIPT: &str = r#"
b() { if "$@" >/dev/null 2>&1; then echo 1; else echo 0; fi; }
echo "systemd=$(b test "$(ps -p 1 -o comm=)" = systemd)"
echo "dockerbin=$(b command -v dockerd)"
echo "docker=$(b systemctl is-active --quiet docker)"
echo "user=$(b id -u runner)"
echo "group=$(b sh -c 'id -nG runner | tr " " "\n" | grep -qx docker')"
echo "usable=$(b runuser -u runner -- timeout 10 docker info)"
"#;

pub async fn prereqs(exec: &dyn Exec, distro: &str) -> Result<Prereqs> {
    let out = bash(exec, distro, "root", None, PREREQS_SCRIPT, &[], None).await?;
    let mut p = Prereqs::default();
    for line in out.stdout_text().lines() {
        let Some((k, v)) = line.trim().split_once('=') else {
            continue;
        };
        let v = v == "1";
        match k {
            "systemd" => p.systemd = v,
            "dockerbin" => p.docker_installed = v,
            "docker" => p.docker = v,
            "user" => p.runner_user = v,
            "group" => p.runner_in_docker_group = v,
            "usable" => p.docker_usable = v,
            _ => {}
        }
    }
    Ok(p)
}

const PREPARE_SCRIPT: &str = r#"
set -e
id -u runner >/dev/null 2>&1 || useradd --create-home --shell /bin/bash runner
if getent group docker >/dev/null; then usermod -aG docker runner; fi
mkdir -p "$1"
chown runner:runner "$1"
"#;

/// Crée l'utilisateur `runner`, l'ajoute au groupe docker et prépare la racine des runners.
/// N'active pas systemd : cela demande de modifier /etc/wsl.conf puis `wsl --shutdown`.
pub async fn prepare(exec: &dyn Exec, distro: &str) -> Result<()> {
    bash(
        exec,
        distro,
        "root",
        None,
        PREPARE_SCRIPT,
        &[RUNNERS_ROOT],
        None,
    )
    .await?;
    Ok(())
}

/// `docker info` répond-il pour l'utilisateur `runner` ? Sert au garde-fou Docker Desktop.
/// Un WSL qui ne répond pas compte comme « non ».
pub async fn docker_usable(exec: &dyn Exec, distro: &str) -> bool {
    let a = args(
        distro,
        "root",
        None,
        r#"runuser -u runner -- timeout 10 docker info >/dev/null 2>&1"#,
        &[],
    );
    matches!(exec.run(WSL, &a, None).await, Ok(o) if o.success())
}

const DOCKER_SCRIPT: &str = r#"
set -e
if ! command -v dockerd >/dev/null 2>&1; then
  if ! command -v curl >/dev/null 2>&1; then
    apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq curl ca-certificates
  fi
  # Script d'installation officiel de Docker Engine (dépôt apt de Docker).
  curl -fsSL https://get.docker.com -o /tmp/get-docker.sh
  sh /tmp/get-docker.sh >/dev/null
  rm -f /tmp/get-docker.sh
fi
systemctl enable --now docker >/dev/null
if id -u runner >/dev/null 2>&1; then usermod -aG docker runner; fi
"#;

/// Installe Docker Engine s'il manque (script officiel get.docker.com), puis l'active et le démarre.
pub async fn setup_docker(exec: &dyn Exec, distro: &str) -> Result<()> {
    bash_t(
        exec,
        distro,
        "root",
        None,
        DOCKER_SCRIPT,
        &[],
        None,
        LONG_TIMEOUT,
    )
    .await?;
    Ok(())
}

const EXTRACT_SCRIPT: &str = r#"
set -e
src="$(wslpath -u "$1")"
mkdir -p "$2"
tar xzf "$src" -C "$2"
chown -R runner:runner "$2"
# Dépendances .NET du runner (libicu…) : installées seulement si elles manquent, car apt est long.
if ldd "$2/bin/Runner.Listener" 2>/dev/null | grep -q "not found" || ! ldconfig -p | grep -q libicu; then
  "$2/bin/installdependencies.sh" >/dev/null 2>&1 || echo "installdependencies.sh a échoué ; dépendances à vérifier" >&2
fi
"#;

/// Décompresse l'archive (chemin Windows) dans le dossier du runner.
pub async fn extract(
    exec: &dyn Exec,
    distro: &str,
    archive_windows_path: &str,
    dir: &str,
) -> Result<()> {
    check_dir(dir)?;
    bash_t(
        exec,
        distro,
        "root",
        None,
        EXTRACT_SCRIPT,
        &[archive_windows_path, dir],
        None,
        LONG_TIMEOUT,
    )
    .await?;
    Ok(())
}

const CONFIG_SCRIPT: &str = r#"
IFS= read -r T
export ACTIONS_RUNNER_INPUT_TOKEN="$T"
unset T
exec ./config.sh --unattended --replace --url "$1" --name "$2" --labels "$3" --work _work
"#;

/// Enregistre le runner auprès de GitHub. Le jeton passe par l'entrée standard.
pub async fn configure(
    exec: &dyn Exec,
    distro: &str,
    dir: &str,
    url: &str,
    name: &str,
    labels: &[String],
    token: &SecretString,
) -> Result<()> {
    check_dir(dir)?;
    validate_name(name)?;
    validate_labels(labels)?;
    let stdin = format!("{}\n", token.expose_secret());
    let labels = labels.join(",");
    bash_t(
        exec,
        distro,
        RUNNER_USER,
        Some(dir),
        CONFIG_SCRIPT,
        &[url, name, &labels],
        Some(stdin.as_bytes()),
        LONG_TIMEOUT,
    )
    .await?;
    Ok(())
}

const SERVICE_INSTALL_SCRIPT: &str = r#"
set -e
./svc.sh install runner >/dev/null
./svc.sh start >/dev/null
cat .service
"#;

/// Installe et démarre le service systemd ; renvoie son nom.
pub async fn install_service(exec: &dyn Exec, distro: &str, dir: &str) -> Result<String> {
    check_dir(dir)?;
    let out = bash_t(
        exec,
        distro,
        "root",
        Some(dir),
        SERVICE_INSTALL_SCRIPT,
        &[],
        None,
        LONG_TIMEOUT,
    )
    .await?;
    let name = out
        .stdout_text()
        .lines()
        .last()
        .unwrap_or_default()
        .trim()
        .to_owned();
    check_service(&name)?;
    Ok(name)
}

const SERVICE_UNINSTALL_SCRIPT: &str = r#"
if [ -f .service ]; then ./svc.sh stop >/dev/null 2>&1 || true; ./svc.sh uninstall >/dev/null; fi
"#;

pub async fn uninstall_service(exec: &dyn Exec, distro: &str, dir: &str) -> Result<()> {
    check_dir(dir)?;
    bash(
        exec,
        distro,
        "root",
        Some(dir),
        SERVICE_UNINSTALL_SCRIPT,
        &[],
        None,
    )
    .await?;
    Ok(())
}

const UNCONFIG_SCRIPT: &str = r#"
IFS= read -r T
export ACTIONS_RUNNER_INPUT_TOKEN="$T"
unset T
exec ./config.sh remove --unattended
"#;

/// Désenregistre le runner côté GitHub. Le jeton de suppression passe par l'entrée standard.
pub async fn unconfigure(
    exec: &dyn Exec,
    distro: &str,
    dir: &str,
    token: &SecretString,
) -> Result<()> {
    check_dir(dir)?;
    let stdin = format!("{}\n", token.expose_secret());
    bash_t(
        exec,
        distro,
        RUNNER_USER,
        Some(dir),
        UNCONFIG_SCRIPT,
        &[],
        Some(stdin.as_bytes()),
        LONG_TIMEOUT,
    )
    .await?;
    Ok(())
}

pub async fn delete_dir(exec: &dyn Exec, distro: &str, dir: &str) -> Result<()> {
    check_dir(dir)?;
    bash(
        exec,
        distro,
        "root",
        None,
        r#"rm -rf -- "$1""#,
        &[dir],
        None,
    )
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceAction {
    Start,
    Stop,
}

pub async fn service_ctl(
    exec: &dyn Exec,
    distro: &str,
    service: &str,
    action: ServiceAction,
) -> Result<()> {
    services_ctl(exec, distro, &[service.to_owned()], action).await
}

/// Démarre ou arrête plusieurs services en un seul appel à `wsl.exe` (systemctl en accepte plusieurs).
pub async fn services_ctl(
    exec: &dyn Exec,
    distro: &str,
    services: &[String],
    action: ServiceAction,
) -> Result<()> {
    if services.is_empty() {
        return Ok(());
    }
    for s in services {
        check_service(s)?;
    }
    let verb = match action {
        ServiceAction::Start => "start",
        ServiceAction::Stop => "stop",
    };
    let mut positional = vec![verb];
    positional.extend(services.iter().map(String::as_str));
    bash(
        exec,
        distro,
        "root",
        None,
        r#"v="$1"; shift; systemctl "$v" "$@""#,
        &positional,
        None,
    )
    .await?;
    Ok(())
}

/// État actif ou non de chaque service, dans l'ordre donné. Un seul appel à `wsl.exe`.
/// Si WSL ne répond pas, tous les services sont considérés comme arrêtés.
pub async fn services_active(
    exec: &dyn Exec,
    distro: &str,
    services: &[String],
) -> Result<Vec<bool>> {
    if services.is_empty() {
        return Ok(vec![]);
    }
    for s in services {
        check_service(s)?;
    }
    let refs: Vec<&str> = services.iter().map(String::as_str).collect();
    // `systemctl is-active` renvoie un code non nul dès qu'un service est inactif : on lit la sortie.
    let out = exec
        .run(
            WSL,
            &args(distro, "root", None, r#"systemctl is-active "$@""#, &refs),
            None,
        )
        .await?;
    let lines: Vec<String> = out
        .stdout_text()
        .lines()
        .map(|l| l.trim().to_owned())
        .collect();
    Ok(services
        .iter()
        .enumerate()
        .map(|(i, _)| lines.get(i).is_some_and(|l| l == "active"))
        .collect())
}

/// Dernières lignes du journal systemd du service.
pub async fn service_logs(
    exec: &dyn Exec,
    distro: &str,
    service: &str,
    lines: u32,
) -> Result<String> {
    check_service(service)?;
    let n = lines.clamp(10, 2000).to_string();
    let out = bash(
        exec,
        distro,
        "root",
        None,
        r#"journalctl -u "$1" -n "$2" --no-pager -o short-iso"#,
        &[service, &n],
        None,
    )
    .await?;
    Ok(crate::redact::redact(&out.stdout_text()))
}

/// Arguments d'un processus qui garde la distribution en vie tant qu'il tourne.
pub fn keepalive_args(distro: &str) -> Vec<String> {
    vec![
        "-d".into(),
        distro.into(),
        "-u".into(),
        RUNNER_USER.into(),
        "--exec".into(),
        "sleep".into(),
        "infinity".into(),
    ]
}

/// Version installée, lue dans le dossier du runner (`./config.sh --version`).
pub async fn runner_version(exec: &dyn Exec, distro: &str, dir: &str) -> Result<String> {
    check_dir(dir)?;
    let out = bash(
        exec,
        distro,
        RUNNER_USER,
        Some(dir),
        "./config.sh --version",
        &[],
        None,
    )
    .await?;
    Ok(out.stdout_text().trim().to_owned())
}

/// Ancienneté minimale (en jours) de ce que le nettoyage supprime.
pub const CLEANUP_DAYS: u32 = 7;

const CLEANUP_SCRIPT: &str = r#"
days="$1"
h=$((days * 24))
d() { runuser -u runner -- "$@"; }
if d timeout 20 docker info >/dev/null 2>&1; then
  r=$(d docker container prune -f --filter "until=${h}h" 2>&1 | grep -iE 'reclaimed|^total' | tail -n1)
  echo "Conteneurs arrêtés : ${r:-rien à supprimer}"
  r=$(d docker image prune -af --filter "until=${h}h" 2>&1 | grep -iE 'reclaimed|^total' | tail -n1)
  echo "Images inutilisées : ${r:-rien à supprimer}"
  r=$(d docker builder prune -af --filter "until=${h}h" 2>&1 | grep -iE 'reclaimed|^total' | tail -n1)
  echo "Cache de build : ${r:-rien à supprimer}"
else
  echo "Docker ne répond pas : rien n'a été nettoyé côté Docker."
fi
n=$(find "$2" -mindepth 3 -maxdepth 3 -path '*/_diag/*' -type f -mtime +"$days" -print -delete 2>/dev/null | wc -l)
echo "Anciens journaux des runners supprimés : $n"
"#;

/// Nettoyage sans interruption : conteneurs arrêtés, images inutilisées et cache de build de plus
/// de `CLEANUP_DAYS` jours, et anciens journaux `_diag` des runners. Renvoie un compte rendu.
///
/// Avec Docker Desktop, le moteur est partagé avec le reste du PC : les images inutilisées
/// depuis une semaine sont supprimées, quelles qu'elles soient.
pub async fn cleanup(exec: &dyn Exec, distro: &str) -> Result<String> {
    let days = CLEANUP_DAYS.to_string();
    let out = bash_t(
        exec,
        distro,
        "root",
        None,
        CLEANUP_SCRIPT,
        &[&days, RUNNERS_ROOT],
        None,
        LONG_TIMEOUT,
    )
    .await?;
    Ok(out.stdout_text().trim().to_owned())
}

const CLEAN_WORK_SCRIPT: &str = r#"
before=$(du -scm -- "${@/%//_work}" 2>/dev/null | tail -n1 | cut -f1)
for d in "$@"; do
  [ -d "$d/_work" ] && find "$d/_work" -mindepth 1 -maxdepth 1 -exec rm -rf -- {} +
done
echo "Dossiers de travail vidés : $# runner(s), ${before:-0} Mo libérés"
"#;

/// Vide `_work` des runners donnés. Les services doivent être arrêtés avant.
pub async fn clean_work(exec: &dyn Exec, distro: &str, dirs: &[String]) -> Result<String> {
    if dirs.is_empty() {
        return Ok(String::new());
    }
    for d in dirs {
        check_dir(d)?;
    }
    let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
    let out = bash_t(
        exec,
        distro,
        "root",
        None,
        CLEAN_WORK_SCRIPT,
        &refs,
        None,
        LONG_TIMEOUT,
    )
    .await?;
    Ok(out.stdout_text().trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::mock::MockExec;

    const TOKEN: &str = "AABBCCDDEEFFGGHHIIJJKKLLMM123";

    #[tokio::test]
    async fn plusieurs_services_en_un_appel() {
        let m = MockExec::new(|_| MockExec::ok(""));
        let services = vec![
            "actions.runner.powange-app.pc-wsl-1.service".to_owned(),
            "actions.runner.powange-app.pc-wsl-2.service".to_owned(),
        ];
        services_ctl(&m, "Ubuntu", &services, ServiceAction::Start)
            .await
            .unwrap();
        let calls = m.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            &calls[0].args[calls[0].args.len() - 3..],
            &["start", services[0].as_str(), services[1].as_str()]
        );
        assert!(
            services_ctl(&m, "Ubuntu", &["sshd.service".into()], ServiceAction::Stop)
                .await
                .is_err()
        );
        services_ctl(&m, "Ubuntu", &[], ServiceAction::Stop)
            .await
            .unwrap();
        assert_eq!(m.calls().len(), 1);
    }

    #[tokio::test]
    async fn nettoyage_refuse_un_dossier_hors_racine() {
        let m = MockExec::new(|_| MockExec::ok(""));
        assert!(clean_work(&m, "Ubuntu", &["/home/runner".into()])
            .await
            .is_err());
        assert!(
            clean_work(&m, "Ubuntu", &["/opt/actions-runners/../etc".into()])
                .await
                .is_err()
        );
        assert!(m.calls().is_empty());
    }

    #[tokio::test]
    async fn liste_des_distributions() {
        let m = MockExec::new(|_| MockExec::ok("Ubuntu\r\n\r\nUbuntu-24.04\r\n"));
        assert_eq!(distros(&m).await.unwrap(), vec!["Ubuntu", "Ubuntu-24.04"]);
    }

    #[tokio::test]
    async fn lecture_des_prerequis() {
        let m = MockExec::new(|_| {
            MockExec::ok("systemd=1\ndockerbin=1\ndocker=1\nuser=0\ngroup=0\nusable=1\n")
        });
        let p = prereqs(&m, "Ubuntu").await.unwrap();
        assert!(p.systemd && p.docker_installed && p.docker && p.docker_usable && !p.runner_user);
        assert!(!p.ready(DockerMode::Engine) && !p.ready(DockerMode::Desktop));
        let desktop = Prereqs {
            systemd: true,
            runner_user: true,
            docker_usable: true,
            ..Prereqs::default()
        };
        assert!(desktop.ready(DockerMode::Desktop) && !desktop.ready(DockerMode::Engine));
    }

    #[tokio::test]
    async fn le_jeton_passe_par_stdin_uniquement() {
        let m = MockExec::new(|_| MockExec::ok(""));
        let token = SecretString::from(TOKEN.to_owned());
        configure(
            &m,
            "Ubuntu",
            "/opt/actions-runners/pc-wsl-1",
            "https://github.com/powange/app",
            "pc-wsl-1",
            &["pc".into(), "docker".into()],
            &token,
        )
        .await
        .unwrap();
        unconfigure(&m, "Ubuntu", "/opt/actions-runners/pc-wsl-1", &token)
            .await
            .unwrap();
        for call in m.calls() {
            assert!(
                call.args.iter().all(|a| !a.contains(TOKEN)),
                "jeton dans la ligne de commande"
            );
            assert_eq!(call.stdin.as_deref(), Some(format!("{TOKEN}\n").as_bytes()));
            assert_eq!(call.args[3], RUNNER_USER);
        }
        let cfg = &m.calls()[0];
        assert!(cfg.args.contains(&"--exec".to_owned()));
        assert_eq!(
            &cfg.args[cfg.args.len() - 3..],
            &["https://github.com/powange/app", "pc-wsl-1", "pc,docker"]
        );
    }

    #[tokio::test]
    async fn refuse_les_dossiers_hors_racine() {
        let m = MockExec::new(|_| MockExec::ok(""));
        assert!(delete_dir(&m, "Ubuntu", "/").await.is_err());
        assert!(delete_dir(&m, "Ubuntu", "/opt/actions-runners/../etc")
            .await
            .is_err());
        assert!(delete_dir(&m, "Ubuntu", "/opt/actions-runners/")
            .await
            .is_err());
        assert!(m.calls().is_empty());
        delete_dir(&m, "Ubuntu", "/opt/actions-runners/pc-wsl-1")
            .await
            .unwrap();
        assert_eq!(m.calls().len(), 1);
    }

    #[tokio::test]
    async fn etat_des_services() {
        let m = MockExec::new(|_| crate::exec::Output {
            code: Some(3),
            stdout: b"active\ninactive\n".to_vec(),
            stderr: vec![],
        });
        let s = vec![
            "actions.runner.powange-app.pc-wsl-1.service".to_owned(),
            "actions.runner.powange-app.pc-wsl-2.service".to_owned(),
        ];
        assert_eq!(
            services_active(&m, "Ubuntu", &s).await.unwrap(),
            vec![true, false]
        );
    }

    #[tokio::test]
    async fn nom_de_service_renvoye() {
        let m = MockExec::new(|_| MockExec::ok("actions.runner.powange-app.pc-wsl-1.service\n"));
        let s = install_service(&m, "Ubuntu", "/opt/actions-runners/pc-wsl-1")
            .await
            .unwrap();
        assert_eq!(s, "actions.runner.powange-app.pc-wsl-1.service");
    }

    #[tokio::test]
    async fn nouvelle_tentative_si_wsl_ne_repond_pas() {
        let n = std::sync::atomic::AtomicUsize::new(0);
        let m = MockExec::new(move |_| {
            if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                crate::exec::Output {
                    code: Some(-1),
                    stdout: vec![],
                    stderr: b"Code d'erreur : Wsl/Service/WSAETIMEDOUT".to_vec(),
                }
            } else {
                MockExec::ok("systemd=1\n")
            }
        });
        let p = prereqs(&m, "Ubuntu").await.unwrap();
        assert!(p.systemd);
        assert_eq!(m.calls().len(), 2);
    }

    #[test]
    fn validation_des_noms() {
        assert!(validate_name("pc-wsl-1").is_ok());
        assert!(validate_name("../x").is_err());
        assert!(validate_name("a b").is_err());
        assert!(validate_labels(&["pc".into(), "gpu.nvidia".into()]).is_ok());
        assert!(validate_labels(&["a,b".into()]).is_err());
    }
}
