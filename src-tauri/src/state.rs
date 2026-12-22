//! État partagé de l'appli.

use runnerdeck_core::exec::SystemExec;
use runnerdeck_core::github::GitHub;
use runnerdeck_core::inventory::Config;
use runnerdeck_core::relay::RelayClient;
use runnerdeck_core::secrets::{SecretStore, GITHUB_TOKEN, SERVER_KEY};
use runnerdeck_core::{Error, Result};
use std::path::PathBuf;
use std::sync::Mutex;

pub struct AppState {
    pub config_path: PathBuf,
    pub cache_dir: PathBuf,
    pub config: Mutex<Config>,
    pub secrets: Box<dyn SecretStore>,
    pub exec: SystemExec,
    /// Processus qui garde WSL en vie tant que des runners WSL existent.
    pub keepalive: Mutex<Option<tokio::process::Child>>,
    /// Garde-fou Docker Desktop : état de Docker et services arrêtés faute de Docker.
    pub docker_guard: Mutex<crate::docker_guard::GuardState>,
    /// Une seule opération d'ajout, de suppression ou de nettoyage à la fois.
    pub op_lock: tokio::sync::Mutex<()>,
    /// Dernier état publié à l'interface par la boucle d'actualisation.
    pub last_update: Mutex<Option<crate::refresh::RunnersUpdate>>,
    /// Expiration du jeton GitHub, relue toutes les six heures.
    pub token: Mutex<crate::refresh::TokenInfo>,
    /// Système des runners distants (cible, nom), donné par leur agent.
    pub remote_systems: Mutex<crate::refresh::RemoteSystems>,
    /// Dernière mesure des runners de ce PC, par type, pour le serveur.
    pub local_usage: Mutex<crate::usage::LocalUsage>,
    /// Une autre machine regarde les chiffres de ce PC : on mesure même fenêtre fermée.
    pub watched: std::sync::atomic::AtomicBool,
    /// Dépôts récents des organisations (pour trouver les jobs des runners d'organisation).
    pub org_repos: Mutex<std::collections::HashMap<String, (std::time::Instant, Vec<String>)>>,
}

impl AppState {
    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    pub fn update_config(&self, f: impl FnOnce(&mut Config)) -> Result<Config> {
        let mut guard = self.config.lock().unwrap();
        f(&mut guard);
        guard.save(&self.config_path)?;
        Ok(guard.clone())
    }

    pub fn github(&self) -> Result<GitHub> {
        let token = self.secrets.get(GITHUB_TOKEN)?.ok_or(Error::NoToken)?;
        GitHub::new(token)
    }

    /// Serveur de mesures des autres machines, s'il est réglé.
    pub fn relay(&self) -> Result<Option<RelayClient>> {
        let Some(url) = self.config().server_url else {
            return Ok(None);
        };
        self.secrets
            .get(SERVER_KEY)?
            .map(|key| RelayClient::new(&url, key))
            .transpose()
    }

    /// Lanceur de l'auxiliaire administrateur (UAC).
    pub fn elevator(&self, app: &tauri::AppHandle) -> crate::elevate::UacElevator {
        crate::elevate::UacElevator {
            work_dir: self.cache_dir.join("auxiliaire"),
            parent: crate::elevate::main_hwnd(app),
        }
    }

    pub fn distro(&self) -> Result<String> {
        self.config().wsl_distro.ok_or_else(|| {
            Error::Config("choisis d'abord une distribution WSL dans les réglages".into())
        })
    }
}
