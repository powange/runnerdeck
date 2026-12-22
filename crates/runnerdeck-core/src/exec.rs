//! Exécution de processus externes, derrière un trait pour pouvoir tester sans WSL.

use crate::redact::redact;
use crate::{Error, Result};
use async_trait::async_trait;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
    pub fn stdout_text(&self) -> String {
        decode_text(&self.stdout)
    }
    pub fn stderr_text(&self) -> String {
        decode_text(&self.stderr)
    }
}

/// Décode une sortie de `wsl.exe`, qui peut être en UTF-16LE (avec ou sans BOM) ou en UTF-8.
pub fn decode_text(bytes: &[u8]) -> String {
    let looks_utf16 = bytes.len() >= 2
        && (bytes.starts_with(&[0xFF, 0xFE])
            || bytes
                .iter()
                .skip(1)
                .step_by(2)
                .take(16)
                .filter(|b| **b == 0)
                .count()
                >= 4);
    if looks_utf16 {
        let start = if bytes.starts_with(&[0xFF, 0xFE]) {
            2
        } else {
            0
        };
        let units: Vec<u16> = bytes[start..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            // Outils console Windows (icacls, net, sc…) : page de code OEM (CP850 en français).
            Err(_) => decode_oem(bytes),
        }
    }
}

#[cfg(windows)]
fn decode_oem(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{
        GetOEMCP, MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
    };
    let cp = unsafe { GetOEMCP() };
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
    let len = unsafe { MultiByteToWideChar(cp, flags, bytes, None) };
    if len <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut buf = vec![0u16; len as usize];
    let n = unsafe { MultiByteToWideChar(cp, flags, bytes, Some(&mut buf)) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

#[cfg(not(windows))]
fn decode_oem(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Délai par défaut d'une commande : un `wsl.exe` qui ne répond plus ne doit pas bloquer l'appli.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(90);
/// Délai des opérations longues : installation de Docker, dépendances du runner, enregistrement.
pub const LONG_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Exécute `program args…`, en écrivant éventuellement `stdin` (le seul canal autorisé pour un jeton).
#[async_trait]
pub trait Exec: Send + Sync {
    /// Exécution avec le délai par défaut.
    async fn run(&self, program: &str, args: &[String], stdin: Option<&[u8]>) -> Result<Output> {
        self.run_timeout(program, args, stdin, DEFAULT_TIMEOUT)
            .await
    }

    /// Exécution limitée à `timeout` : au-delà, le processus est tué et `Error::Timeout` renvoyée.
    async fn run_timeout(
        &self,
        program: &str,
        args: &[String],
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Output>;

    /// Comme `run`, avec des variables d'environnement secrètes (jamais dans la ligne de commande).
    async fn run_env(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &secrecy::SecretString)],
    ) -> Result<Output>;
}

/// Exécution réelle, sans fenêtre de console sous Windows.
///
/// Les appels à `wsl.exe` sont faits un par un : plusieurs sessions WSL ouvertes en même temps
/// (actualisation, garde-fou Docker, assistant) chargent le service WSL, qui finit par répondre
/// `Wsl/Service/WSAETIMEDOUT` sur certaines versions.
#[derive(Default)]
pub struct SystemExec {
    wsl_lock: tokio::sync::Mutex<()>,
}

impl SystemExec {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl Exec for SystemExec {
    async fn run_timeout(
        &self,
        program: &str,
        args: &[String],
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Output> {
        let _guard = if program.eq_ignore_ascii_case("wsl.exe") {
            Some(self.wsl_lock.lock().await)
        } else {
            None
        };
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .env("WSL_UTF8", "1")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let work = async {
            let mut child = cmd.spawn()?;
            if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
                pipe.write_all(data).await?;
                pipe.shutdown().await?;
            }
            // `kill_on_drop` : si le délai expire, le futur est abandonné et le processus tué.
            Ok::<_, Error>(child.wait_with_output().await?)
        };
        let out = with_timeout(program, args, timeout, work).await?;
        Ok(Output {
            code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    async fn run_env(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &secrecy::SecretString)],
    ) -> Result<Output> {
        use secrecy::ExposeSecret;
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in env {
            cmd.env(k, v.expose_secret());
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let work = async { Ok::<_, Error>(cmd.spawn()?.wait_with_output().await?) };
        let out = with_timeout(program, args, LONG_TIMEOUT, work).await?;
        Ok(Output {
            code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }
}

async fn with_timeout<T>(
    program: &str,
    args: &[String],
    timeout: Duration,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(timeout, work).await {
        Ok(r) => r,
        Err(_) => {
            let command = redact(&summarize(program, args));
            tracing::warn!(%command, secs = timeout.as_secs(), "commande abandonnée : délai dépassé");
            Err(Error::Timeout {
                command,
                secs: timeout.as_secs(),
            })
        }
    }
}

/// Résumé lisible d'une commande pour un message d'erreur : les scripts `bash -c` sont remplacés
/// par « (script) » et les arguments longs sont tronqués.
pub fn summarize(program: &str, args: &[String]) -> String {
    let mut out = vec![program.to_owned()];
    let mut skip_script = false;
    for a in args {
        if skip_script {
            out.push("(script)".into());
            skip_script = false;
            continue;
        }
        if a == "-c" {
            skip_script = true;
        }
        let one_line = a.replace(['\n', '\r'], " ");
        out.push(if one_line.chars().count() > 60 {
            format!("{}…", one_line.chars().take(60).collect::<String>())
        } else {
            one_line
        });
    }
    out.join(" ")
}

/// Exécute et transforme un code de retour non nul en erreur lisible (masquée).
pub async fn run_checked(
    exec: &dyn Exec,
    program: &str,
    args: &[String],
    stdin: Option<&[u8]>,
) -> Result<Output> {
    run_checked_timeout(exec, program, args, stdin, DEFAULT_TIMEOUT).await
}

/// `run_checked` avec un délai choisi.
pub async fn run_checked_timeout(
    exec: &dyn Exec,
    program: &str,
    args: &[String],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output> {
    let out = exec.run_timeout(program, args, stdin, timeout).await?;
    if out.success() {
        Ok(out)
    } else {
        let mut stderr = out.stderr_text();
        if stderr.trim().is_empty() {
            stderr = out.stdout_text();
        }
        let tail: String = stderr
            .lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        Err(Error::Command {
            command: redact(&summarize(program, args)),
            code: out.code,
            stderr: redact(tail.trim()),
        })
    }
}

/// Variante de `run_checked` avec variables d'environnement secrètes.
pub async fn run_checked_env(
    exec: &dyn Exec,
    program: &str,
    args: &[String],
    env: &[(&str, &secrecy::SecretString)],
) -> Result<Output> {
    let out = exec.run_env(program, args, env).await?;
    if out.success() {
        return Ok(out);
    }
    let mut text = out.stderr_text();
    if text.trim().is_empty() {
        text = out.stdout_text();
    }
    let tail: Vec<&str> = text.lines().rev().take(5).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    Err(Error::Command {
        command: redact(&summarize(program, args)),
        code: out.code,
        stderr: redact(tail.join("\n").trim()),
    })
}

#[cfg(test)]
pub mod mock {
    //! Exécuteur factice qui enregistre les appels et renvoie des réponses programmées.
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Clone)]
    pub struct Call {
        pub program: String,
        pub args: Vec<String>,
        pub stdin: Option<Vec<u8>>,
        /// Noms et valeurs des variables secrètes passées (pour vérifier qu'elles ne fuient pas en argument).
        pub env: Vec<(String, String)>,
    }

    type Responder = Box<dyn Fn(&Call) -> Output + Send + Sync>;

    pub struct MockExec {
        pub calls: Mutex<Vec<Call>>,
        responder: Responder,
    }

    impl MockExec {
        pub fn new(responder: impl Fn(&Call) -> Output + Send + Sync + 'static) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                responder: Box::new(responder),
            }
        }
        pub fn ok(stdout: &str) -> Output {
            Output {
                code: Some(0),
                stdout: stdout.as_bytes().to_vec(),
                stderr: vec![],
            }
        }
        pub fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Exec for MockExec {
        async fn run_timeout(
            &self,
            program: &str,
            args: &[String],
            stdin: Option<&[u8]>,
            _timeout: Duration,
        ) -> Result<Output> {
            let call = Call {
                program: program.into(),
                args: args.to_vec(),
                stdin: stdin.map(<[u8]>::to_vec),
                env: vec![],
            };
            let out = (self.responder)(&call);
            self.calls.lock().unwrap().push(call);
            Ok(out)
        }

        async fn run_env(
            &self,
            program: &str,
            args: &[String],
            env: &[(&str, &secrecy::SecretString)],
        ) -> Result<Output> {
            use secrecy::ExposeSecret;
            let call = Call {
                program: program.into(),
                args: args.to_vec(),
                stdin: None,
                env: env
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.expose_secret().to_owned()))
                    .collect(),
            };
            let out = (self.responder)(&call);
            self.calls.lock().unwrap().push(call);
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_utf16_avec_bom() {
        let mut b = vec![0xFF, 0xFE];
        for u in "Ubuntu\r\n".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_text(&b), "Ubuntu\r\n");
    }

    #[test]
    fn decode_utf16_sans_bom() {
        let mut b = vec![];
        for u in "Ubuntu-24.04\r\n".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_text(&b), "Ubuntu-24.04\r\n");
    }

    #[test]
    fn resume_des_commandes() {
        let args: Vec<String> = [
            "-d",
            "Ubuntu",
            "--exec",
            "bash",
            "-c",
            "echo a\necho b",
            "bash",
            "x",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            summarize("wsl.exe", &args),
            "wsl.exe -d Ubuntu --exec bash -c (script) bash x"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delai_depasse_tue_la_commande() {
        let exec = SystemExec::new();
        let start = std::time::Instant::now();
        let r = exec
            .run_timeout("sleep", &["5".into()], None, Duration::from_millis(200))
            .await;
        assert!(matches!(r, Err(Error::Timeout { secs: 0, .. })), "{r:?}");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn decode_utf8() {
        assert_eq!(decode_text("Ubuntu\n".as_bytes()), "Ubuntu\n");
    }
}
