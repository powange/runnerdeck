//! Client minimal de l'API REST GitHub.

use crate::{Error, Result};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

pub const API: &str = "https://api.github.com";
const USER_AGENT: &str = concat!("RunnerDeck/", env!("CARGO_PKG_VERSION"));

/// Cible d'un runner : un dépôt, ou une organisation (runner partagé par ses dépôts).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Scope {
    Repo { owner: String, repo: String },
    Org { org: String },
}

impl Scope {
    fn api_path(&self) -> String {
        match self {
            Scope::Repo { owner, repo } => format!("repos/{owner}/{repo}/actions/runners"),
            Scope::Org { org } => format!("orgs/{org}/actions/runners"),
        }
    }
    /// URL passée à `config.sh --url`.
    pub fn html_url(&self) -> String {
        match self {
            Scope::Repo { owner, repo } => format!("https://github.com/{owner}/{repo}"),
            Scope::Org { org } => format!("https://github.com/{org}"),
        }
    }
    /// Libellé court pour l'interface.
    pub fn label(&self) -> String {
        match self {
            Scope::Repo { owner, repo } => format!("{owner}/{repo}"),
            Scope::Org { org } => org.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct User {
    pub login: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Permissions {
    #[serde(default)]
    pub admin: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RepoOwner {
    pub login: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Repo {
    pub name: String,
    pub full_name: String,
    pub private: bool,
    pub owner: RepoOwner,
    #[serde(default)]
    pub permissions: Option<Permissions>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Label {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct GhRunner {
    pub id: u64,
    pub name: String,
    pub os: String,
    /// "online" ou "offline".
    pub status: String,
    pub busy: bool,
    #[serde(default)]
    pub labels: Vec<Label>,
}

#[derive(Deserialize)]
struct RunnerList {
    runners: Vec<GhRunner>,
}

#[derive(Deserialize)]
struct TokenResponse {
    token: SecretString,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    /// Empreinte fournie par GitHub, de la forme "sha256:…", si disponible.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    pub assets: Vec<Asset>,
}

impl Release {
    /// Version sans le "v" initial.
    pub fn version(&self) -> &str {
        self.tag_name.trim_start_matches('v')
    }
}

#[derive(Clone)]
pub struct GitHub {
    http: reqwest::Client,
    token: SecretString,
    base: String,
}

impl GitHub {
    pub fn new(token: SecretString) -> Result<Self> {
        Self::with_base(token, API)
    }

    pub fn with_base(token: SecretString, base: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            token,
            base: base.trim_end_matches('/').to_owned(),
        })
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut auth = reqwest::header::HeaderValue::from_str(&format!(
            "Bearer {}",
            self.token.expose_secret()
        ))
        .unwrap_or_else(|_| reqwest::header::HeaderValue::from_static(""));
        auth.set_sensitive(true);
        self.http
            .request(
                method,
                format!("{}/{}", self.base, path.trim_start_matches('/')),
            )
            .header(reqwest::header::AUTHORIZATION, auth)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    async fn send(&self, rb: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let resp = rb.send().await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        #[derive(Deserialize)]
        struct Msg {
            message: Option<String>,
        }
        let message = resp
            .json::<Msg>()
            .await
            .ok()
            .and_then(|m| m.message)
            .unwrap_or_else(|| status.canonical_reason().unwrap_or("erreur").to_owned());
        Err(Error::GitHub {
            status: status.as_u16(),
            message: crate::redact::redact(&message),
        })
    }

    pub async fn user(&self) -> Result<User> {
        Ok(self
            .send(self.req(reqwest::Method::GET, "user"))
            .await?
            .json()
            .await?)
    }

    /// Dépôts sur lesquels le jeton a les droits d'administration (nécessaires pour gérer des runners).
    pub async fn admin_repos(&self) -> Result<Vec<Repo>> {
        let mut all = Vec::new();
        for page in 1..=20 {
            let path = format!("user/repos?per_page=100&page={page}&sort=full_name");
            let batch: Vec<Repo> = self
                .send(self.req(reqwest::Method::GET, &path))
                .await?
                .json()
                .await?;
            let done = batch.len() < 100;
            all.extend(
                batch
                    .into_iter()
                    .filter(|r| r.permissions.as_ref().is_some_and(|p| p.admin)),
            );
            if done {
                break;
            }
        }
        Ok(all)
    }

    pub async fn runners(&self, scope: &Scope) -> Result<Vec<GhRunner>> {
        let mut all = Vec::new();
        for page in 1..=10 {
            let path = format!("{}?per_page=100&page={page}", scope.api_path());
            let list: RunnerList = self
                .send(self.req(reqwest::Method::GET, &path))
                .await?
                .json()
                .await?;
            let done = list.runners.len() < 100;
            all.extend(list.runners);
            if done {
                break;
            }
        }
        Ok(all)
    }

    /// Jeton d'enregistrement (valable une heure). Ne jamais l'afficher ni le journaliser.
    pub async fn registration_token(&self, scope: &Scope) -> Result<SecretString> {
        let path = format!("{}/registration-token", scope.api_path());
        let t: TokenResponse = self
            .send(self.req(reqwest::Method::POST, &path))
            .await?
            .json()
            .await?;
        Ok(t.token)
    }

    /// Jeton de suppression (valable une heure). Ne jamais l'afficher ni le journaliser.
    pub async fn remove_token(&self, scope: &Scope) -> Result<SecretString> {
        let path = format!("{}/remove-token", scope.api_path());
        let t: TokenResponse = self
            .send(self.req(reqwest::Method::POST, &path))
            .await?
            .json()
            .await?;
        Ok(t.token)
    }

    /// Supprime un runner côté GitHub (repli si `config remove` n'a pas pu le faire).
    pub async fn delete_runner(&self, scope: &Scope, id: u64) -> Result<()> {
        let path = format!("{}/{id}", scope.api_path());
        self.send(self.req(reqwest::Method::DELETE, &path)).await?;
        Ok(())
    }

    pub async fn latest_runner_release(&self) -> Result<Release> {
        Ok(self
            .send(self.req(reqwest::Method::GET, "repos/actions/runner/releases/latest"))
            .await?
            .json()
            .await?)
    }

    /// Client HTTP sans en-tête d'autorisation, pour télécharger les paquets publics.
    pub fn download_client(&self) -> reqwest::Client {
        Self::plain_client()
    }

    /// Client HTTP sans jeton, pour les téléchargements publics.
    pub fn plain_client() -> reqwest::Client {
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chemins_api() {
        let r = Scope::Repo {
            owner: "powange".into(),
            repo: "app".into(),
        };
        assert_eq!(r.api_path(), "repos/powange/app/actions/runners");
        assert_eq!(r.html_url(), "https://github.com/powange/app");
        let o = Scope::Org { org: "acme".into() };
        assert_eq!(o.api_path(), "orgs/acme/actions/runners");
        assert_eq!(o.html_url(), "https://github.com/acme");
    }

    #[test]
    fn lecture_runners() {
        let json = r#"{"total_count":1,"runners":[{"id":7,"name":"pc-wsl-1","os":"Linux","status":"online","busy":true,"labels":[{"id":1,"name":"self-hosted","type":"read-only"},{"id":2,"name":"pc","type":"custom"}]}]}"#;
        let l: RunnerList = serde_json::from_str(json).unwrap();
        assert_eq!(l.runners[0].name, "pc-wsl-1");
        assert!(l.runners[0].busy);
        assert_eq!(l.runners[0].labels[1].name, "pc");
    }

    #[test]
    fn version_sans_v() {
        let r = Release {
            tag_name: "v2.330.0".into(),
            body: None,
            assets: vec![],
        };
        assert_eq!(r.version(), "2.330.0");
    }
}
