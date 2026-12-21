use thiserror::Error;

/// Erreurs du cœur. Les messages sont en français et ne contiennent jamais de secret.
#[derive(Debug, Error)]
pub enum Error {
    #[error("aucun jeton GitHub enregistré")]
    NoToken,
    #[error("GitHub a répondu {status} : {message}")]
    GitHub { status: u16, message: String },
    #[error("erreur réseau : {0}")]
    Network(String),
    #[error("le fichier téléchargé ne correspond pas à l'empreinte SHA-256 attendue")]
    ChecksumMismatch,
    #[error("empreinte SHA-256 introuvable pour {0} dans la release")]
    ChecksumMissing(String),
    #[error("paquet {0} introuvable dans la release")]
    AssetMissing(String),
    #[error("la commande « {command} » a échoué (code {code:?}) : {stderr}")]
    Command {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
    #[error("WSL : {0}")]
    Wsl(String),
    #[error("Gestionnaire d'identification : {0}")]
    Secrets(String),
    #[error("configuration : {0}")]
    Config(String),
    #[error("runner introuvable : {0}")]
    RunnerNotFound(String),
    #[error("entrée invalide : {0}")]
    Invalid(String),
    #[error("E/S : {0}")]
    Io(#[from] std::io::Error),
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // On n'utilise pas `e.to_string()` tel quel : on retire l'URL par précaution.
        let e = e.without_url();
        Error::Network(crate::redact::redact(&e.to_string()))
    }
}

pub type Result<T> = std::result::Result<T, Error>;
