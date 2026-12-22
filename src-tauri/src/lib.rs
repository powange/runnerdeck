mod autostart;
mod commands;
mod docker_guard;
mod elevate;
mod keepalive;
mod refresh;
mod state;
mod tray;
mod usage;

use runnerdeck_core::exec::SystemExec;
use runnerdeck_core::inventory::Config;
use runnerdeck_core::redact::RedactingWriter;
use runnerdeck_core::secrets::platform_store;
use state::AppState;
use std::sync::Mutex;
use tauri::Manager;

/// Journal de l'appli : fichier unique, filtré par le masquage des jetons.
fn init_logging(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("runnerdeck.log");
    // Rotation simple : au-delà de 1 Mo, l'ancien journal devient runnerdeck.old.log.
    if std::fs::metadata(&path)
        .map(|m| m.len() > 1_000_000)
        .unwrap_or(false)
    {
        let _ = std::fs::rename(&path, dir.join("runnerdeck.old.log"));
    }
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(Mutex::new(RedactingWriter::new(file)))
        .try_init();
}

/// Point d'entrée de l'auxiliaire élevé (`--helper <fichier>`).
pub fn helper_main(path: &std::path::Path) -> i32 {
    elevate::helper_main(path)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app)
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![autostart::HIDDEN_ARG]),
        ))
        .setup(|app| {
            let paths = app.path();
            let config_path = paths.app_config_dir()?.join("config.toml");
            let data = paths.app_local_data_dir()?;
            init_logging(&data.join("logs"));
            let config = Config::load(&config_path).unwrap_or_else(|e| {
                tracing::error!("configuration illisible, valeurs par défaut utilisées : {e}");
                Config::default()
            });
            let start_with_windows = config.start_with_windows;
            app.manage(AppState {
                config_path,
                cache_dir: data.join("cache"),
                config: Mutex::new(config),
                secrets: platform_store(),
                exec: SystemExec::new(),
                keepalive: Mutex::new(None),
                docker_guard: Mutex::new(Default::default()),
                op_lock: tokio::sync::Mutex::new(()),
                last_update: Mutex::new(None),
                token: Mutex::new(Default::default()),
                remote_systems: Mutex::new(Default::default()),
                local_usage: Mutex::new(Default::default()),
                watched: Default::default(),
                org_repos: Mutex::new(Default::default()),
            });
            autostart::sync(app.handle(), start_with_windows);
            // Lancée à l'ouverture de session : la fenêtre reste cachée, l'icône suffit.
            if !std::env::args().any(|a| a == autostart::HIDDEN_ARG) {
                tray::show_main(app.handle());
            }
            tray::build(app.handle())?;
            refresh::spawn_loop(app.handle().clone());
            usage::spawn_loops(app.handle().clone());
            tracing::info!("RunnerDeck {} démarré", env!("CARGO_PKG_VERSION"));
            Ok(())
        })
        .on_window_event(|window, event| {
            // Fermer la fenêtre la cache : l'icône reste dans la barre des tâches.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::auth_save_token,
            commands::auth_status,
            commands::auth_forget,
            commands::repos_list,
            commands::runners_list,
            commands::wsl_distros,
            commands::wsl_prereqs,
            commands::wsl_prepare,
            commands::wsl_setup_docker,
            commands::settings_get,
            commands::settings_set,
            commands::server_get,
            commands::server_test,
            commands::server_save,
            commands::server_forget,
            commands::suggest_names,
            commands::runner_add,
            commands::runner_remove,
            commands::runner_service,
            commands::runners_service_all,
            commands::runner_logs,
            commands::disk_cleanup,
            commands::windows_prereqs,
            commands::windows_setup,
            docker_guard::docker_guard_status,
        ])
        .run(tauri::generate_context!())
        .expect("erreur au lancement de RunnerDeck");
}
