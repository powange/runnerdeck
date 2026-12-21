//! Outils dont les jobs ont besoin sous le compte `gh-runner` : Node.js, Rust et le compilateur
//! C++ de Visual Studio. Détection sans élévation ; installation par l'auxiliaire UAC.
//!
//! Les services lisent les variables d'environnement de la machine au démarrage de Windows
//! seulement : on écrit donc `PATH` dans le fichier `.path` de chaque runner et `RUSTUP_HOME`,
//! `CARGO_HOME` dans son fichier `.env`, que le runner lit à chaque démarrage.

use crate::exec::Exec;
use crate::package::download_verified;
use crate::winrunner::RUNNERS_ROOT;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Dossier partagé des outils installés par RunnerDeck (Rust).
pub fn tools_dir() -> PathBuf {
    PathBuf::from(format!(r"{RUNNERS_ROOT}\_outils"))
}
pub fn rustup_home() -> PathBuf {
    PathBuf::from(format!(r"{RUNNERS_ROOT}\_outils\rustup"))
}
pub fn cargo_home() -> PathBuf {
    PathBuf::from(format!(r"{RUNNERS_ROOT}\_outils\cargo"))
}
fn cargo_bin() -> String {
    format!(r"{RUNNERS_ROOT}\_outils\cargo\bin")
}
pub fn node_exe() -> PathBuf {
    PathBuf::from(r"C:\Program Files\nodejs\node.exe")
}

const RUSTUP_URL: &str =
    "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe";
const VSWHERE: &str = r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Node,
    Rust,
    BuildTools,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ToolsStatus {
    pub node: bool,
    pub rust: bool,
    pub build_tools: bool,
}

/// Présence des outils, vue par tous les comptes. Sans élévation.
pub async fn status(exec: &dyn Exec) -> ToolsStatus {
    let build_tools = match exec
        .run(
            VSWHERE,
            &[
                "-products".into(),
                "*".into(),
                "-requires".into(),
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64".into(),
                "-property".into(),
                "installationPath".into(),
            ],
            None,
        )
        .await
    {
        Ok(o) => o.success() && !o.stdout_text().trim().is_empty(),
        Err(_) => false,
    };
    ToolsStatus {
        node: node_exe().exists(),
        rust: Path::new(&format!(r"{}\cargo.exe", cargo_bin())).exists(),
        build_tools,
    }
}

/// Télécharge `rustup-init.exe` et vérifie son empreinte publiée par rust-lang.org.
pub async fn download_rustup(
    client: &reqwest::Client,
    cache_dir: &Path,
) -> Result<(PathBuf, String)> {
    let text = client
        .get(format!("{RUSTUP_URL}.sha256"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let sha =
        parse_sha256(&text).ok_or_else(|| Error::ChecksumMissing("rustup-init.exe".into()))?;
    let dest = cache_dir.join("rustup-init.exe");
    let path = download_verified(client, RUSTUP_URL, &sha, &dest).await?;
    Ok((path, sha))
}

pub fn parse_sha256(text: &str) -> Option<String> {
    let first = text.split_whitespace().next()?.to_ascii_lowercase();
    (first.len() == 64 && first.chars().all(|c| c.is_ascii_hexdigit())).then_some(first)
}

/// Remplace les `%VAR%` par leur valeur dans l'environnement courant (variables machine
/// communes à tous les comptes : SystemRoot, ProgramFiles…).
pub fn expand_vars(s: &str, get: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match get(name) {
                    Some(v) if !name.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// PATH machine (registre HKLM), sans les dossiers propres à l'utilisateur courant.
pub async fn machine_path(exec: &dyn Exec) -> Result<String> {
    let out = crate::exec::run_checked(
        exec,
        "reg.exe",
        &[
            "query".into(),
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment".into(),
            "/v".into(),
            "Path".into(),
        ],
        None,
    )
    .await?;
    parse_reg_value(&out.stdout_text())
        .map(|v| expand_vars(&v, |k| std::env::var(k).ok()))
        .ok_or_else(|| Error::Invalid("PATH machine illisible".into()))
}

fn parse_reg_value(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("Path")?.trim_start();
        let rest = rest
            .strip_prefix("REG_EXPAND_SZ")
            .or_else(|| rest.strip_prefix("REG_SZ"))?;
        Some(rest.trim().to_owned())
    })
}

/// Contenu de `.path` : outils RunnerDeck en tête, puis le PATH machine.
pub fn runner_path(machine_path: &str, rust: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if rust {
        parts.push(cargo_bin());
    }
    parts.extend(
        machine_path
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned),
    );
    parts.dedup();
    parts.join(";")
}

/// Fusionne nos variables dans un `.env` existant (une variable `CLE=valeur` par ligne).
pub fn merge_env(existing: &str, vars: &[(&str, String)]) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let key = l.split('=').next().unwrap_or("").trim();
            !l.trim().is_empty() && !vars.iter().any(|(k, _)| *k == key)
        })
        .map(str::to_owned)
        .collect();
    lines.extend(vars.iter().map(|(k, v)| format!("{k}={v}")));
    let mut s = lines.join("\n");
    s.push('\n');
    s
}

/// Écrit `.path` et `.env` d'un runner Windows pour qu'il voie les outils installés.
pub async fn write_runner_env(exec: &dyn Exec, dir: &Path) -> Result<()> {
    crate::winrunner::check_dir(dir)?;
    let st = status(exec).await;
    let path = runner_path(&machine_path(exec).await?, st.rust);
    tokio::fs::write(dir.join(".path"), path).await?;
    let env_file = dir.join(".env");
    let existing = tokio::fs::read_to_string(&env_file)
        .await
        .unwrap_or_default();
    let mut vars = Vec::new();
    if st.rust {
        vars.push(("RUSTUP_HOME", rustup_home().to_string_lossy().into_owned()));
        vars.push(("CARGO_HOME", cargo_home().to_string_lossy().into_owned()));
    }
    tokio::fs::write(&env_file, merge_env(&existing, &vars)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empreinte_rustup() {
        let h = "a".repeat(64);
        assert_eq!(parse_sha256(&format!("{h} *rustup-init.exe\n")), Some(h));
        assert_eq!(parse_sha256("pas une empreinte"), None);
    }

    #[test]
    fn expansion_variables() {
        let get = |k: &str| (k == "SystemRoot").then(|| r"C:\Windows".to_owned());
        assert_eq!(
            expand_vars(r"%SystemRoot%\system32;%Inconnu%;50%", get),
            r"C:\Windows\system32;%Inconnu%;50%"
        );
    }

    #[test]
    fn lecture_registre() {
        let out = "\r\nHKEY_LOCAL_MACHINE\\SYSTEM\\...\\Environment\r\n    Path    REG_EXPAND_SZ    %SystemRoot%\\system32;C:\\Program Files\\nodejs\\\r\n\r\n";
        assert_eq!(
            parse_reg_value(out).as_deref(),
            Some(r"%SystemRoot%\system32;C:\Program Files\nodejs\")
        );
    }

    #[test]
    fn path_runner() {
        let p = runner_path(r"C:\Windows;;C:\Windows", true);
        assert!(p.starts_with(r"C:\actions-runners\_outils\cargo\bin;C:\Windows"));
        assert_eq!(runner_path("A;B", false), "A;B");
    }

    #[test]
    fn fusion_env() {
        let merged = merge_env(
            "LANG=fr\nCARGO_HOME=ancien\n",
            &[("CARGO_HOME", "neuf".into())],
        );
        assert_eq!(merged, "LANG=fr\nCARGO_HOME=neuf\n");
    }
}
