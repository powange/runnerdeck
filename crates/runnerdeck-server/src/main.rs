//! `runnerdeck-server serveur` : reçoit les mesures des agents, les rend à l'appli.
//! `runnerdeck-server agent` : mesure les runners de cette machine et les envoie.
//! `runnerdeck-server sante` : contrôle de santé du conteneur serveur.

#[cfg(unix)]
mod agent;
mod server;

use runnerdeck_core::relay::{DEFAULT_PORT, MIN_KEY_LEN};

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn key() -> Result<String, String> {
    let key = env("RUNNERDECK_CLE").ok_or("RUNNERDECK_CLE manque : choisis une clé d'accès")?;
    if key.len() < MIN_KEY_LEN {
        return Err(format!(
            "RUNNERDECK_CLE est trop courte : {MIN_KEY_LEN} caractères au moins"
        ));
    }
    Ok(key)
}

async fn health() -> Result<(), String> {
    let url = format!("http://127.0.0.1:{DEFAULT_PORT}/sante");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    resp.error_for_status().map_err(|e| e.to_string())?;
    Ok(())
}

/// Docker arrête un conteneur avec SIGTERM, que le processus 1 ignore s'il ne l'écoute pas.
async fn stopped() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn run(mode: Option<&str>) -> Result<(), String> {
    match mode {
        Some("serveur") => server::run(&key()?).await,
        #[cfg(unix)]
        Some("agent") => {
            let url = env("RUNNERDECK_SERVEUR")
                .ok_or("RUNNERDECK_SERVEUR manque : l'adresse du serveur")?;
            agent::run(&url, key()?, env("RUNNERDECK_MACHINE")).await
        }
        Some("sante") => health().await,
        _ => Err("usage : runnerdeck-server serveur | agent | sante".into()),
    }
}

#[tokio::main]
async fn main() {
    let mode = std::env::args().nth(1);
    let result = tokio::select! {
        r = run(mode.as_deref()) => r,
        _ = stopped() => Ok(()),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
