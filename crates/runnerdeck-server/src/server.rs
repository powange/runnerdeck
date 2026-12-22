use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header::AUTHORIZATION, HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use runnerdeck_core::relay::{AgentReport, MachineState, ServerState, DEFAULT_PORT, PATH};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Une machine muette depuis plus longtemps est oubliée.
const FORGET: Duration = Duration::from_secs(3600);
const MAX_MACHINES: usize = 100;
const MAX_BODY: usize = 256 * 1024;

struct App {
    /// Condensé de la clé : la comparaison ne dépend ni de sa longueur, ni de son début.
    key: [u8; 32],
    machines: Mutex<BTreeMap<String, (Instant, AgentReport)>>,
}

impl App {
    fn check(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        let given = headers
            .get(AUTHORIZATION)
            .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "))
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let given: [u8; 32] = Sha256::digest(given).into();
        let diff = given
            .iter()
            .zip(&self.key)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if diff == 0 {
            Ok(())
        } else {
            Err(StatusCode::UNAUTHORIZED)
        }
    }
}

async fn receive(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, StatusCode> {
    app.check(&headers)?;
    let report: AgentReport =
        serde_json::from_slice(&body).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let mut machines = app.machines.lock().unwrap();
    machines.retain(|_, (at, _)| at.elapsed() < FORGET);
    if !machines.contains_key(&report.machine) {
        if machines.len() >= MAX_MACHINES {
            return Err(StatusCode::INSUFFICIENT_STORAGE);
        }
        println!(
            "Nouvelle machine : {:?} (agent {:?})",
            report.machine, report.version
        );
    }
    machines.insert(report.machine.clone(), (Instant::now(), report));
    Ok(StatusCode::NO_CONTENT)
}

async fn read(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<ServerState>, StatusCode> {
    app.check(&headers)?;
    let mut machines = app.machines.lock().unwrap();
    machines.retain(|_, (at, _)| at.elapsed() < FORGET);
    Ok(Json(ServerState {
        version: env!("CARGO_PKG_VERSION").into(),
        machines: machines
            .values()
            .map(|(at, report)| MachineState {
                age_secs: at.elapsed().as_secs(),
                report: report.clone(),
            })
            .collect(),
    }))
}

fn router(key: &str) -> Router {
    Router::new()
        .route(PATH, get(read).post(receive))
        .route("/sante", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(Arc::new(App {
            key: Sha256::digest(key).into(),
            machines: Mutex::default(),
        }))
}

pub async fn run(key: &str) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", DEFAULT_PORT))
        .await
        .map_err(|e| format!("port {DEFAULT_PORT} indisponible : {e}"))?;
    println!(
        "Serveur RunnerDeck {} prêt sur le port {DEFAULT_PORT}",
        env!("CARGO_PKG_VERSION")
    );
    axum::serve(listener, router(key))
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use runnerdeck_core::relay::{MachineSystem, RelayClient};
    use runnerdeck_core::usage::RunnerUsage;

    #[tokio::test]
    async fn aller_retour() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router("une-cle-de-test-0001")).await });
        let client = |key: &str| RelayClient::new(&url, key.to_owned().into()).unwrap();
        let good = client("une-cle-de-test-0001");
        assert!(good.fetch().await.unwrap().machines.is_empty());
        let report = |memory| AgentReport {
            machine: "geekom".into(),
            system: MachineSystem::Linux,
            version: "0.4.0".into(),
            runners: vec![RunnerUsage {
                scope_label: "powange/app".into(),
                name: "g-1".into(),
                cpu: Some(12.5),
                memory,
                memory_percent: None,
                containers: 1,
            }],
        };
        good.push(&report(1)).await.unwrap();
        good.push(&report(2)).await.unwrap();
        let state = good.fetch().await.unwrap();
        assert_eq!(state.machines.len(), 1);
        assert_eq!(state.machines[0].report, report(2));

        let bad = client("une-cle-de-test-0002");
        let e = bad.fetch().await.unwrap_err().to_string();
        assert!(e.contains("clé d'accès refusée"), "{e}");
        assert!(bad.push(&report(3)).await.is_err());
        assert_eq!(good.fetch().await.unwrap().machines[0].report, report(2));
        // Une autre page répond à cette adresse.
        let e = RelayClient::new(&format!("{url}/x"), "k".to_owned().into())
            .unwrap()
            .fetch()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("pas un serveur RunnerDeck"), "{e}");
    }
}
