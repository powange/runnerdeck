//! Échanges avec le serveur de mesures (`runnerdeck-server`) : il reçoit les chiffres des agents
//! et des RunnerDeck installés sur les autres machines, et l'appli les lit.

use crate::usage::RunnerUsage;
use crate::{Error, Result};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 8787;
/// Chemin des mesures : POST pour les agents, GET pour l'appli.
pub const PATH: &str = "/api/v1/mesures";
/// En dessous, la clé se devine trop facilement.
pub const MIN_KEY_LEN: usize = 16;
/// Au-delà, les chiffres d'une machine sont trop vieux pour être affichés.
pub const MAX_AGE_SECS: u64 = 20;

/// Système d'une machine, avec les valeurs du champ `system` de l'interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineSystem {
    Linux,
    Wsl,
}

/// Réponse à un envoi.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    /// Une appli a lu les mesures il y a peu. Sinon, inutile de mesurer.
    pub watched: bool,
}

/// Ce qu'un agent, ou une appli, envoie.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentReport {
    pub machine: String,
    pub system: MachineSystem,
    /// Version de l'agent.
    pub version: String,
    /// Personne ne regarde : la machine est là, mais ne mesure pas.
    #[serde(default)]
    pub paused: bool,
    pub runners: Vec<RunnerUsage>,
}

/// Dernière mesure d'une machine, telle que le serveur la rend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineState {
    /// Secondes écoulées depuis la réception, selon le serveur (les horloges peuvent différer).
    pub age_secs: u64,
    #[serde(flatten)]
    pub report: AgentReport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerState {
    /// Version du serveur.
    pub version: String,
    pub machines: Vec<MachineState>,
}

/// Adresse saisie par l'utilisateur, remise en forme. Sans `http://`, on complète avec le protocole
/// et, s'il manque aussi, le port par défaut.
pub fn normalize_url(input: &str) -> Result<String> {
    let input = input.trim();
    let bad = || Error::Invalid(format!("adresse du serveur : « {input} »"));
    let bare = !input.contains("://");
    let text = if bare {
        format!("http://{input}")
    } else {
        input.to_owned()
    };
    let mut url = url::Url::parse(&text).map_err(|_| bad())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    // `Url` efface le port 80 : on regarde la saisie pour savoir s'il a été donné.
    let authority = input.split('/').next().unwrap_or_default();
    let has_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if bare && !has_port {
        url.set_port(Some(DEFAULT_PORT)).map_err(|_| bad())?;
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Client du serveur, pour l'agent comme pour l'appli.
pub struct RelayClient {
    http: reqwest::Client,
    url: String,
    key: SecretString,
}

impl RelayClient {
    pub fn new(url: &str, key: SecretString) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("RunnerDeck")
            .timeout(Duration::from_secs(5))
            // Le serveur est sur le réseau local : ni proxy, ni redirection vers une autre adresse.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            url: format!("{}{PATH}", normalize_url(url)?),
            key,
        })
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let resp = req
            .bearer_auth(self.key.expose_secret())
            .send()
            .await
            .map_err(|e| {
                Error::Server(if e.is_timeout() {
                    "pas de réponse en 5 secondes. Vérifie l'adresse et que la stack tourne.".into()
                } else if e.is_connect() {
                    "connexion impossible. Vérifie l'adresse, le port et que la stack tourne."
                        .into()
                } else {
                    Error::from(e).to_string()
                })
            })?;
        match resp.status().as_u16() {
            200..=299 => Ok(resp),
            401 => Err(Error::Server("clé d'accès refusée".into())),
            404 | 405 => Err(Error::Server(
                "cette adresse répond, mais ce n'est pas un serveur RunnerDeck".into(),
            )),
            s => Err(Error::Server(format!("réponse inattendue (code {s})"))),
        }
    }

    /// Envoie une mesure ; renvoie vrai si quelqu'un regarde les chiffres.
    pub async fn push(&self, report: &AgentReport) -> Result<bool> {
        let resp = self.send(self.http.post(&self.url).json(report)).await?;
        // Un serveur 0.4.0 répond sans contenu : dans le doute, on mesure.
        Ok(resp.json::<Receipt>().await.map_or(true, |r| r.watched))
    }

    pub async fn fetch(&self) -> Result<ServerState> {
        let resp = self.send(self.http.get(&self.url)).await?;
        resp.json().await.map_err(|_| {
            Error::Server("réponse illisible : ce n'est pas un serveur RunnerDeck, ou sa version ne correspond pas à celle de l'appli".into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresses() {
        let ok = |s: &str| normalize_url(s).unwrap();
        assert_eq!(ok(" 192.168.1.20 "), "http://192.168.1.20:8787");
        assert_eq!(ok("beelink:9000/"), "http://beelink:9000");
        assert_eq!(ok("beelink:80"), "http://beelink");
        assert_eq!(ok("[fe80::1]"), "http://[fe80::1]:8787");
        assert_eq!(ok("http://beelink"), "http://beelink");
        assert_eq!(ok("https://a.fr/mesures/"), "https://a.fr/mesures");
        for bad in ["", "ftp://a", "http://moi:secret@a", "http://a/?x=1", "a b"] {
            assert!(normalize_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn format_des_echanges() {
        let json = r#"{"age_secs":3,"machine":"geekom","system":"wsl","version":"0.4.0","runners":[
            {"scope_label":"powange/app","name":"g-1","cpu":null,"memory":5,"memory_percent":1.5,"containers":0}]}"#;
        let m: MachineState = serde_json::from_str(json).unwrap();
        assert_eq!(m.report.system, MachineSystem::Wsl);
        assert_eq!(m.report.runners[0].cpu, None);
        let back: MachineState = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }
}
