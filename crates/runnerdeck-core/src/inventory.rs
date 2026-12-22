//! Configuration de l'appli et inventaire des runners installés sur ce PC (sans aucun secret).

use crate::github::Scope;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunnerKind {
    /// Runner Linux dans WSL2, service systemd.
    Wsl,
    /// Runner Windows natif, service Windows (v0.2).
    Windows,
}

/// Quel Docker les runners WSL utilisent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockerMode {
    /// Docker Engine installé dans la distribution, service systemd.
    #[default]
    Engine,
    /// Docker Desktop sous Windows, avec l'intégration WSL de la distribution.
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalRunner {
    pub name: String,
    pub kind: RunnerKind,
    pub scope: Scope,
    pub labels: Vec<String>,
    /// Dossier d'installation (chemin Linux pour WSL).
    pub dir: String,
    /// Nom du service systemd ou Windows.
    pub service: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Distribution WSL utilisée pour les runners Linux.
    pub wsl_distro: Option<String>,
    /// Docker utilisé par les runners WSL.
    pub docker_mode: DockerMode,
    /// Intervalle d'actualisation, en secondes.
    pub refresh_seconds: u64,
    /// Étiquettes proposées par défaut dans l'assistant.
    pub default_labels: Vec<String>,
    /// Préfixe proposé pour les noms des runners WSL.
    pub wsl_name_prefix: String,
    /// Préfixe proposé pour les noms des runners Windows.
    pub win_name_prefix: String,
    /// Étiquettes proposées par défaut pour les runners Windows.
    pub win_default_labels: Vec<String>,
    /// Dépôts ou organisations suivis même sans runner local (pour voir le GEEKOM, par exemple).
    pub watched_scopes: Vec<Scope>,
    /// Lancer RunnerDeck à l'ouverture de session Windows (fenêtre cachée).
    pub start_with_windows: bool,
    /// Nettoyage Docker et journaux chaque semaine, sans arrêter les runners.
    pub weekly_cleanup: bool,
    /// Date du dernier nettoyage (secondes depuis 1970).
    pub last_cleanup: Option<u64>,
    /// Adresse du serveur qui rassemble les mesures des autres machines.
    pub server_url: Option<String>,
    pub runners: Vec<LocalRunner>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            wsl_distro: None,
            docker_mode: DockerMode::Engine,
            refresh_seconds: 30,
            default_labels: vec!["pc".into(), "docker".into()],
            wsl_name_prefix: "pc-wsl".into(),
            win_name_prefix: "pc-win".into(),
            win_default_labels: vec!["pc".into(), "windows".into()],
            watched_scopes: vec![],
            start_with_windows: true,
            weekly_cleanup: false,
            last_cleanup: None,
            server_url: None,
            runners: vec![],
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| Error::Config(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Écriture atomique : fichier temporaire puis renommage.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn find(&self, scope: &Scope, name: &str) -> Option<&LocalRunner> {
        self.runners
            .iter()
            .find(|r| &r.scope == scope && r.name == name)
    }

    /// Noms déjà pris sur ce PC pour un nouveau runner. Les runners WSL partagent un seul dossier
    /// racine (`/opt/actions-runners/<nom>`) : leur nom doit être unique tous dépôts confondus.
    pub fn taken_names(&self, kind: RunnerKind, scope: &Scope) -> Vec<String> {
        self.runners
            .iter()
            .filter(|r| &r.scope == scope || (kind == RunnerKind::Wsl && r.kind == RunnerKind::Wsl))
            .map(|r| r.name.clone())
            .collect()
    }

    /// Refuse un nom déjà pris ou répété. Sans ce contrôle, l'installation échouerait dans le
    /// dossier du runner existant et l'annulation effacerait ce dernier.
    pub fn check_new_names(&self, kind: RunnerKind, scope: &Scope, names: &[String]) -> Result<()> {
        let taken = self.taken_names(kind, scope);
        for (i, n) in names.iter().enumerate() {
            // Sans tenir compte de la casse : c'est la règle des dossiers Windows et de GitHub.
            let same = |o: &String| o.eq_ignore_ascii_case(n);
            if taken.iter().any(same) || names[..i].iter().any(same) {
                return Err(Error::Invalid(format!(
                    "le nom « {n} » est déjà utilisé par un runner de ce PC"
                )));
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, scope: &Scope, name: &str) {
        self.runners
            .retain(|r| !(&r.scope == scope && r.name == name));
    }

    /// Toutes les cibles à interroger : celles des runners locaux, plus les cibles suivies.
    pub fn scopes(&self) -> Vec<Scope> {
        let mut out: Vec<Scope> = Vec::new();
        for s in self
            .runners
            .iter()
            .map(|r| &r.scope)
            .chain(self.watched_scopes.iter())
        {
            if !out.contains(s) {
                out.push(s.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(name: &str) -> LocalRunner {
        LocalRunner {
            name: name.into(),
            kind: RunnerKind::Wsl,
            scope: Scope::Repo {
                owner: "powange".into(),
                repo: "app".into(),
            },
            labels: vec!["pc".into()],
            dir: format!("/opt/actions-runners/{name}"),
            service: format!("actions.runner.powange-app.{name}.service"),
        }
    }

    #[test]
    fn aller_retour_toml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let c = Config {
            wsl_distro: Some("Ubuntu".into()),
            runners: vec![runner("pc-wsl-1")],
            ..Config::default()
        };
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
    }

    #[test]
    fn noms_deja_pris() {
        let c = Config {
            runners: vec![runner("pc-wsl-1")],
            ..Config::default()
        };
        let same = runner("x").scope;
        let other = Scope::Org { org: "acme".into() };
        let check = |kind, scope: &Scope, names: &[&str]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            c.check_new_names(kind, scope, &names).is_ok()
        };
        assert!(check(RunnerKind::Wsl, &same, &["pc-wsl-2", "pc-wsl-3"]));
        assert!(!check(RunnerKind::Wsl, &same, &["pc-wsl-1"]));
        // Même dossier WSL, même pour un autre dépôt.
        assert!(!check(RunnerKind::Wsl, &other, &["PC-WSL-1"]));
        assert!(check(RunnerKind::Windows, &other, &["pc-wsl-1"]));
        assert!(!check(RunnerKind::Windows, &same, &["pc-wsl-1"]));
        assert!(!check(RunnerKind::Wsl, &same, &["a", "a"]));
    }

    #[test]
    fn cibles_sans_doublon() {
        let mut c = Config::default();
        c.runners.push(runner("a"));
        c.runners.push(runner("b"));
        c.watched_scopes.push(Scope::Org { org: "acme".into() });
        assert_eq!(c.scopes().len(), 2);
    }
}
