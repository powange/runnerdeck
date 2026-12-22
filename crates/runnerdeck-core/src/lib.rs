//! Cœur de RunnerDeck.
//!
//! Ce crate ne dépend pas de Tauri : il se teste sous Linux comme sous Windows.
//! Règle absolue : aucun jeton (PAT, jeton d'enregistrement, jeton de suppression)
//! ne doit apparaître dans une ligne de commande, un journal ou une erreur.

#[cfg(unix)]
pub mod agent;
pub mod error;
pub mod exec;
pub mod github;
pub mod inventory;
pub mod ops;
pub mod package;
pub mod redact;
pub mod relay;
pub mod secrets;
pub mod state;
pub mod usage;
#[cfg(windows)]
pub mod winhelper;
pub mod winrunner;
pub mod wintools;
pub mod wsl;

pub use error::{Error, Result};
