//! Maintien en vie de WSL : un `wsl.exe … sleep infinity` discret tant que des runners WSL existent.
//! Sans lui, WSL arrête la distribution après une période sans processus attaché.

use crate::state::AppState;
use runnerdeck_core::inventory::RunnerKind;
use runnerdeck_core::wsl;
use tauri::{AppHandle, Manager};

pub fn refresh(app: &AppHandle) {
    let state = app.state::<AppState>();
    let cfg = state.config();
    let wanted = cfg.runners.iter().any(|r| r.kind == RunnerKind::Wsl);
    let mut slot = state.keepalive.lock().unwrap();

    if let Some(child) = slot.as_mut() {
        let alive = matches!(child.try_wait(), Ok(None));
        if alive && wanted {
            return;
        }
        let _ = child.start_kill();
        *slot = None;
    }
    let (true, Some(distro)) = (wanted, cfg.wsl_distro) else {
        return;
    };

    let mut cmd = tokio::process::Command::new(wsl::WSL);
    cmd.args(wsl::keepalive_args(&distro))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    match cmd.spawn() {
        Ok(child) => *slot = Some(child),
        Err(e) => tracing::warn!("impossible de lancer le maintien de WSL : {e}"),
    }
}
