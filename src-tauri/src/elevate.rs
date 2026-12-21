//! Auxiliaire élevé : l'appli se relance elle-même avec `--helper <fichier>` via UAC (« runas »).
//!
//! Le fichier de requête ne contient aucun secret : le mot de passe du compte de service est lu
//! par l'auxiliaire dans le Gestionnaire d'identification.

use runnerdeck_core::winrunner::{Elevator, HelperRequest, HelperResult};
use runnerdeck_core::{Error, Result};
use std::path::{Path, PathBuf};

pub struct UacElevator {
    pub work_dir: PathBuf,
}

#[async_trait::async_trait]
impl Elevator for UacElevator {
    async fn run(&self, request: &HelperRequest) -> Result<()> {
        request.validate()?;
        std::fs::create_dir_all(&self.work_dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let req_path = self.work_dir.join(format!("auxiliaire-{stamp}.json"));
        let res_path = result_path(&req_path);
        std::fs::write(&req_path, serde_json::to_vec(request).map_err(json_err)?)?;
        let launched = {
            let p = req_path.clone();
            tokio::task::spawn_blocking(move || launch_and_wait(&p))
                .await
                .map_err(|e| Error::Invalid(e.to_string()))?
        };
        let _ = std::fs::remove_file(&req_path);
        launched?;
        let text = std::fs::read_to_string(&res_path).map_err(|_| {
            Error::Invalid("l'auxiliaire administrateur n'a pas rendu de résultat".into())
        })?;
        let _ = std::fs::remove_file(&res_path);
        let result: HelperResult = serde_json::from_str(&text).map_err(json_err)?;
        if result.ok {
            Ok(())
        } else {
            Err(Error::Invalid(
                result
                    .error
                    .unwrap_or_else(|| "échec de l'auxiliaire".into()),
            ))
        }
    }
}

fn json_err(e: serde_json::Error) -> Error {
    Error::Invalid(format!("requête de l'auxiliaire illisible : {e}"))
}

fn result_path(req: &Path) -> PathBuf {
    req.with_extension("result.json")
}

/// Point d'entrée de l'auxiliaire (processus élevé) : exécute la requête, écrit le résultat.
pub fn helper_main(req_path: &Path) -> i32 {
    let outcome = std::fs::read_to_string(req_path)
        .map_err(Error::from)
        .and_then(|t| serde_json::from_str::<HelperRequest>(&t).map_err(json_err))
        .and_then(|r| execute(&r));
    let result = match outcome {
        Ok(()) => HelperResult {
            ok: true,
            error: None,
        },
        Err(e) => HelperResult {
            ok: false,
            error: Some(runnerdeck_core::redact::redact(&e.to_string())),
        },
    };
    let code = if result.ok { 0 } else { 1 };
    let _ = std::fs::write(
        result_path(req_path),
        serde_json::to_vec(&result).unwrap_or_default(),
    );
    code
}

#[cfg(windows)]
fn execute(r: &HelperRequest) -> Result<()> {
    runnerdeck_core::winhelper::execute(r)
}

#[cfg(not(windows))]
fn execute(_: &HelperRequest) -> Result<()> {
    Err(Error::Invalid(
        "auxiliaire disponible sous Windows seulement".into(),
    ))
}

#[cfg(windows)]
fn launch_and_wait(req_path: &Path) -> Result<()> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = HSTRING::from(std::env::current_exe()?.as_os_str());
    let params = HSTRING::from(format!("--helper \"{}\"", req_path.display()));
    let verb = HSTRING::from("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Err(Error::Invalid(
                "autorisation administrateur refusée : rien n'a été modifié".into(),
            ));
        }
        return Err(Error::Invalid(format!(
            "lancement de l'auxiliaire administrateur impossible : {e}"
        )));
    }
    if info.hProcess.is_invalid() {
        return Err(Error::Invalid("auxiliaire administrateur non lancé".into()));
    }
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
    }
    Ok(())
}

#[cfg(not(windows))]
fn launch_and_wait(_: &Path) -> Result<()> {
    Err(Error::Invalid(
        "runners Windows disponibles sous Windows seulement".into(),
    ))
}
