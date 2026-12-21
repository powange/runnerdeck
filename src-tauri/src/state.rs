//! État partagé de l'appli.

use runnerdeck_core::exec::SystemExec;
use runnerdeck_core::github::GitHub;
use runnerdeck_core::inventory::Config;
use runnerdeck_core::secrets::{SecretStore, GITHUB_TOKEN};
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
    /// Une seule opération d'ajout ou de suppression à la fois.
    pub op_lock: tokio::sync::Mutex<()>,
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
