//! Masquage des jetons dans tout texte destiné à un journal ou à l'interface.

use regex::Regex;
use std::io::Write;
use std::sync::OnceLock;

const MASK: &str = "***";

fn patterns() -> &'static [Regex] {
    static P: OnceLock<Vec<Regex>> = OnceLock::new();
    P.get_or_init(|| {
        [
            // Jetons classiques et fine-grained.
            r"gh[pousr]_[A-Za-z0-9]{20,}",
            r"github_pat_[A-Za-z0-9_]{20,}",
            // Jetons d'enregistrement et de suppression des runners : 29 caractères majuscules/chiffres.
            r"\b[A-Z0-9]{29}\b",
            // En-têtes d'autorisation et arguments --token.
            r"(?i)(authorization:\s*(?:bearer|token)\s+)\S+",
            r"(?i)(--token[ =])\S+",
            r"(?i)(ACTIONS_RUNNER_INPUT_TOKEN=)\S+",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("motif valide"))
        .collect()
    })
}

/// Remplace tout ce qui ressemble à un jeton par `***`.
pub fn redact(text: &str) -> String {
    let mut out = text.to_owned();
    for re in patterns() {
        out = re
            .replace_all(&out, |c: &regex::Captures| match c.get(1) {
                Some(prefix) => format!("{}{MASK}", prefix.as_str()),
                None => MASK.to_owned(),
            })
            .into_owned();
    }
    out
}

/// Enveloppe d'écriture qui masque les jetons ligne par ligne (pour les journaux).
pub struct RedactingWriter<W: Write> {
    inner: W,
}

impl<W: Write> RedactingWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.inner.write_all(redact(&text).as_bytes())?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masque_les_pat() {
        let s = redact("jeton ghp_abcdefghijklmnopqrstuvwxyz0123456789 fin");
        assert_eq!(s, "jeton *** fin");
        let s = redact("github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz");
        assert_eq!(s, "***");
    }

    #[test]
    fn masque_les_jetons_d_enregistrement() {
        let s = redact("token AABBCCDDEEFFGGHHIIJJKKLLMM123 ok");
        assert_eq!(s, "token *** ok");
    }

    #[test]
    fn masque_les_arguments_et_en_tetes() {
        assert_eq!(
            redact("./config.sh --token abc123"),
            "./config.sh --token ***"
        );
        assert_eq!(
            redact("Authorization: Bearer xyz"),
            "Authorization: Bearer ***"
        );
        assert_eq!(
            redact("ACTIONS_RUNNER_INPUT_TOKEN=secret"),
            "ACTIONS_RUNNER_INPUT_TOKEN=***"
        );
    }

    #[test]
    fn laisse_le_texte_normal() {
        let s = "Listening for Jobs\nRunning job: tests";
        assert_eq!(redact(s), s);
    }

    #[test]
    fn writer_masque() {
        let mut buf = Vec::new();
        {
            let mut w = RedactingWriter::new(&mut buf);
            write!(w, "jeton ghp_abcdefghijklmnopqrstuvwxyz0123456789").unwrap();
        }
        assert_eq!(String::from_utf8(buf).unwrap(), "jeton ***");
    }
}
