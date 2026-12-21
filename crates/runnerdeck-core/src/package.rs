//! Paquets officiels `actions/runner` : choix de l'archive, empreinte SHA-256, téléchargement vérifié.

use crate::github::{Asset, Release};
use crate::{Error, Result};
use futures_util::StreamExt;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    LinuxX64,
    WinX64,
}

impl Platform {
    /// Clé utilisée par GitHub dans les noms de fichiers et les notes de version.
    pub fn key(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "linux-x64",
            Platform::WinX64 => "win-x64",
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "tar.gz",
            Platform::WinX64 => "zip",
        }
    }
}

pub fn asset_name(version: &str, platform: Platform) -> String {
    format!(
        "actions-runner-{}-{version}.{}",
        platform.key(),
        platform.extension()
    )
}

pub fn find_asset(release: &Release, platform: Platform) -> Result<&Asset> {
    let name = asset_name(release.version(), platform);
    release
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or(Error::AssetMissing(name))
}

/// Empreinte attendue : d'abord le champ `digest` de l'API, sinon les notes de version.
pub fn expected_sha256(release: &Release, platform: Platform) -> Result<String> {
    let asset = find_asset(release, platform)?;
    if let Some(d) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    {
        if is_sha256(d) {
            return Ok(d.to_ascii_lowercase());
        }
    }
    let body = release.body.as_deref().unwrap_or_default();
    sha_from_notes(body, platform).ok_or_else(|| Error::ChecksumMissing(asset.name.clone()))
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Les notes de version listent une empreinte par plateforme, soit entre marqueurs
/// `<!-- BEGIN SHA linux-x64 -->…<!-- END SHA linux-x64 -->`, soit sur une ligne qui nomme la plateforme.
fn sha_from_notes(body: &str, platform: Platform) -> Option<String> {
    let key = platform.key();
    let marked = Regex::new(&format!(r"BEGIN SHA {key}\s*-->\s*([0-9a-fA-F]{{64}})")).ok()?;
    if let Some(c) = marked.captures(body) {
        return Some(c[1].to_ascii_lowercase());
    }
    let hex = Regex::new(r"\b[0-9a-fA-F]{64}\b").ok()?;
    let needle = format!("{key}-");
    body.lines()
        .filter(|l| {
            l.contains(&needle) || l.contains(&format!("{key} ")) || l.contains(&format!("{key}:"))
        })
        .find_map(|l| hex.find(l).map(|m| m.as_str().to_ascii_lowercase()))
}

/// Télécharge `url` vers `dest` en calculant le SHA-256 au fil de l'eau.
/// Si l'empreinte ne correspond pas, le fichier est supprimé et l'installation bloquée.
/// Si `dest` existe déjà avec la bonne empreinte (cache), rien n'est téléchargé.
pub async fn download_verified(
    client: &reqwest::Client,
    url: &str,
    expected_sha256: &str,
    dest: &Path,
) -> Result<PathBuf> {
    const ALLOWED: [&str; 2] = [
        "https://github.com/actions/runner/releases/download/",
        "https://static.rust-lang.org/rustup/dist/",
    ];
    if !ALLOWED.iter().any(|p| url.starts_with(p)) {
        return Err(Error::Invalid(
            "adresse de téléchargement inattendue".into(),
        ));
    }
    if dest.exists() && sha256_file(dest).await? == expected_sha256 {
        return Ok(dest.to_path_buf());
    }
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let partial = dest.with_extension("partial");
    let resp = client.get(url).send().await?.error_for_status()?;
    let mut file = tokio::fs::File::create(&partial).await?;
    let mut hasher = Sha256::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    let got = hex::encode(hasher.finalize());
    if got != expected_sha256 {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(Error::ChecksumMismatch);
    }
    tokio::fs::rename(&partial, dest).await?;
    Ok(dest.to_path_buf())
}

pub async fn sha256_file(path: &Path) -> Result<String> {
    let data = tokio::fs::read(path).await?;
    Ok(hex::encode(Sha256::digest(&data)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn release(body: &str, digest: Option<&str>) -> Release {
        Release {
            tag_name: "v2.330.0".into(),
            body: Some(body.into()),
            assets: vec![
                Asset {
                    name: "actions-runner-linux-x64-2.330.0.tar.gz".into(),
                    browser_download_url: "https://github.com/actions/runner/releases/download/v2.330.0/actions-runner-linux-x64-2.330.0.tar.gz".into(),
                    digest: digest.map(Into::into),
                },
                Asset {
                    name: "actions-runner-win-x64-2.330.0.zip".into(),
                    browser_download_url: "https://github.com/actions/runner/releases/download/v2.330.0/actions-runner-win-x64-2.330.0.zip".into(),
                    digest: None,
                },
            ],
        }
    }

    #[test]
    fn noms_des_archives() {
        assert_eq!(
            asset_name("2.330.0", Platform::LinuxX64),
            "actions-runner-linux-x64-2.330.0.tar.gz"
        );
        assert_eq!(
            asset_name("2.330.0", Platform::WinX64),
            "actions-runner-win-x64-2.330.0.zip"
        );
    }

    #[test]
    fn digest_de_l_api_prioritaire() {
        let r = release(&format!("- linux-x64: {H2}"), Some(&format!("sha256:{H1}")));
        assert_eq!(expected_sha256(&r, Platform::LinuxX64).unwrap(), H1);
    }

    #[test]
    fn notes_avec_marqueurs() {
        let body = format!("- actions-runner-win-x64-2.330.0.zip <!-- BEGIN SHA win-x64 -->{H2}<!-- END SHA win-x64 -->\n- actions-runner-linux-x64-2.330.0.tar.gz <!-- BEGIN SHA linux-x64 -->{H1}<!-- END SHA linux-x64 -->");
        let r = release(&body, None);
        assert_eq!(expected_sha256(&r, Platform::LinuxX64).unwrap(), H1);
        assert_eq!(expected_sha256(&r, Platform::WinX64).unwrap(), H2);
    }

    #[test]
    fn notes_en_liste_simple() {
        let body = format!("## SHA-256 Checksums\n- actions-runner-win-x64-2.330.0.zip {H2}\n- actions-runner-linux-x64-2.330.0.tar.gz {H1}\n");
        let r = release(&body, None);
        assert_eq!(expected_sha256(&r, Platform::LinuxX64).unwrap(), H1);
    }

    #[test]
    fn empreinte_absente() {
        let r = release("rien", None);
        assert!(matches!(
            expected_sha256(&r, Platform::LinuxX64),
            Err(Error::ChecksumMissing(_))
        ));
    }

    #[tokio::test]
    async fn refuse_une_adresse_etrangere() {
        let dir = tempfile::tempdir().unwrap();
        let e = download_verified(
            &reqwest::Client::new(),
            "https://exemple.com/x.tar.gz",
            H1,
            &dir.path().join("x"),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, Error::Invalid(_)));
    }

    #[tokio::test]
    async fn cache_valide_reutilise() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.tar.gz");
        tokio::fs::write(&f, b"abc").await.unwrap();
        let sha = sha256_file(&f).await.unwrap();
        // Aucune requête réseau : le fichier en cache a la bonne empreinte.
        let url = "https://github.com/actions/runner/releases/download/v1/a.tar.gz";
        let p = download_verified(&reqwest::Client::new(), url, &sha, &f)
            .await
            .unwrap();
        assert_eq!(p, f);
    }
}
