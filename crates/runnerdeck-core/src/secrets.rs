//! Stockage des secrets : Gestionnaire d'identification Windows, ou mémoire (tests, autres OS).

#[cfg(windows)]
use crate::Error;
use crate::Result;
use secrecy::SecretString;
use std::collections::HashMap;
use std::sync::Mutex;

/// Service sous lequel RunnerDeck range ses secrets.
pub const SERVICE: &str = "runnerdeck";
/// Clé du jeton GitHub.
pub const GITHUB_TOKEN: &str = "github-token";
/// Clé d'accès du serveur de mesures.
pub const SERVER_KEY: &str = "server-key";

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<SecretString>>;
    fn set(&self, key: &str, value: &SecretString) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// Magasin en mémoire, pour les tests et les plateformes sans coffre configuré.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, SecretString>>);

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &SecretString) -> Result<()> {
        self.0.lock().unwrap().insert(key.to_owned(), value.clone());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Gestionnaire d'identification Windows (cible « runnerdeck/<clé> »).
#[cfg(windows)]
pub struct WindowsCredentialStore;

#[cfg(windows)]
impl WindowsCredentialStore {
    fn entry(key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, key).map_err(|e| Error::Secrets(e.to_string()))
    }
}

#[cfg(windows)]
impl SecretStore for WindowsCredentialStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        match Self::entry(key)?.get_password() {
            Ok(p) => Ok(Some(SecretString::from(p))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Secrets(e.to_string())),
        }
    }
    fn set(&self, key: &str, value: &SecretString) -> Result<()> {
        use secrecy::ExposeSecret;
        Self::entry(key)?
            .set_password(value.expose_secret())
            .map_err(|e| Error::Secrets(e.to_string()))
    }
    fn delete(&self, key: &str) -> Result<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Secrets(e.to_string())),
        }
    }
}

/// Magasin par défaut de la plateforme.
pub fn platform_store() -> Box<dyn SecretStore> {
    #[cfg(windows)]
    {
        Box::new(WindowsCredentialStore)
    }
    #[cfg(not(windows))]
    {
        Box::new(MemoryStore::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;

    #[test]
    fn memoire_aller_retour() {
        let s = MemoryStore::default();
        assert!(s.get("a").unwrap().is_none());
        s.set("a", &SecretString::from("x".to_owned())).unwrap();
        assert_eq!(s.get("a").unwrap().unwrap().expose_secret(), "x");
        s.delete("a").unwrap();
        assert!(s.get("a").unwrap().is_none());
    }
}
