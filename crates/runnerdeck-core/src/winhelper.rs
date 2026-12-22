//! Partie Windows : services (sans élévation) et opérations de l'auxiliaire élevé.
#![cfg(windows)]

use crate::secrets::{SecretStore, WindowsCredentialStore};
use crate::winrunner::{
    add_user_ace, HelperOp, HelperRequest, ACCOUNT_PASSWORD_KEY, SERVICE_ACCOUNT,
};
use crate::wsl::ServiceAction;
use crate::{Error, Result};
use secrecy::ExposeSecret;
use std::ffi::{OsStr, OsString};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::Duration;
use windows_service::service::{
    ServiceAccess, ServiceAction as ScAction, ServiceActionType, ServiceErrorControl,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState,
    ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn svc_err(e: windows_service::Error) -> Error {
    Error::Helper(format!("service Windows : {e}"))
}

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager> {
    ServiceManager::local_computer(None::<&str>, access).map_err(svc_err)
}

pub fn service_running(name: &str) -> Result<bool> {
    let svc = manager(ServiceManagerAccess::CONNECT)?
        .open_service(name, ServiceAccess::QUERY_STATUS)
        .map_err(svc_err)?;
    Ok(svc.query_status().map_err(svc_err)?.current_state == ServiceState::Running)
}

/// Numéro du processus du service ; None s'il n'est pas démarré.
pub fn service_pid(name: &str) -> Result<Option<u32>> {
    let svc = manager(ServiceManagerAccess::CONNECT)?
        .open_service(name, ServiceAccess::QUERY_STATUS)
        .map_err(svc_err)?;
    Ok(svc.query_status().map_err(svc_err)?.process_id)
}

pub fn service_ctl(name: &str, action: ServiceAction) -> Result<()> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::STOP;
    let svc = manager(ServiceManagerAccess::CONNECT)?
        .open_service(name, access)
        .map_err(svc_err)?;
    let state = svc.query_status().map_err(svc_err)?.current_state;
    match action {
        ServiceAction::Start if state != ServiceState::Running => {
            svc.start::<&OsStr>(&[]).map_err(svc_err)
        }
        ServiceAction::Stop if state != ServiceState::Stopped => {
            svc.stop().map(|_| ()).map_err(svc_err)
        }
        _ => Ok(()),
    }
}

/// Lance un outil système sans fenêtre ; erreur lisible si le code de retour n'est pas nul.
fn tool(program: &str, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let text = crate::exec::decode_text(&out.stdout);
    if out.status.success() {
        Ok(text)
    } else {
        let err = crate::exec::decode_text(&out.stderr);
        Err(Error::Command {
            command: format!("{program} {}", args.first().copied().unwrap_or_default()),
            code: out.status.code(),
            stderr: crate::redact::redact(if err.trim().is_empty() {
                text.trim()
            } else {
                err.trim()
            }),
        })
    }
}

/// Exécute un lot d'opérations élevées. Appelé uniquement par l'auxiliaire lancé avec UAC.
pub fn execute(request: &HelperRequest) -> Result<()> {
    request.validate()?;
    for op in &request.ops {
        match op {
            HelperOp::EnsureAccount => ensure_account()?,
            HelperOp::InstallService {
                service,
                display_name,
                dir,
            } => install_service(service, display_name, dir, &request.user_sid)?,
            HelperOp::UninstallService { service } => uninstall_service(service)?,
            HelperOp::DeleteDir { dir } => {
                if dir.exists() {
                    std::fs::remove_dir_all(dir)?;
                }
            }
            HelperOp::InstallNode => winget(&["--id", "OpenJS.NodeJS.LTS", "--scope", "machine"])?,
            HelperOp::InstallBuildTools => winget(&[
                "--id",
                "Microsoft.VisualStudio.2022.BuildTools",
                "--override",
                "--quiet --wait --norestart --nocache --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended",
            ])?,
            HelperOp::InstallRust { installer, sha256 } => install_rust(installer, sha256)?,
        }
    }
    Ok(())
}

/// Installe un paquet winget (empreinte vérifiée par winget), sans interaction.
fn winget(args: &[&str]) -> Result<()> {
    let mut all = vec![
        "install",
        "--exact",
        "--silent",
        "--accept-package-agreements",
        "--accept-source-agreements",
        "--disable-interactivity",
    ];
    all.extend_from_slice(args);
    let out = std::process::Command::new("winget.exe")
        .args(&all)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            Error::Helper(format!(
                "winget introuvable ({e}) : installez « App Installer » depuis le Microsoft Store"
            ))
        })?;
    // 3010 : installé, redémarrage conseillé.
    if out.status.success() || out.status.code() == Some(3010) {
        return Ok(());
    }
    let text = crate::exec::decode_text(&out.stdout);
    let last = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    Err(Error::Command {
        command: format!(
            "winget install {}",
            args.get(1).copied().unwrap_or_default()
        ),
        code: out.status.code(),
        stderr: crate::redact::redact(last.trim()),
    })
}

/// Installe Rust (profil minimal, chaîne stable) dans le dossier partagé, accessible à gh-runner.
fn install_rust(installer: &Path, sha256: &str) -> Result<()> {
    use sha2::{Digest, Sha256};
    let data = std::fs::read(installer)?;
    if hex::encode(Sha256::digest(&data)) != sha256.to_ascii_lowercase() {
        return Err(Error::ChecksumMismatch);
    }
    let tools = crate::wintools::tools_dir();
    std::fs::create_dir_all(&tools)?;
    let out = std::process::Command::new(installer)
        .args([
            "-y",
            "--no-modify-path",
            "--profile",
            "minimal",
            "--default-toolchain",
            "stable",
            "--default-host",
            "x86_64-pc-windows-msvc",
        ])
        .env("RUSTUP_HOME", crate::wintools::rustup_home())
        .env("CARGO_HOME", crate::wintools::cargo_home())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !out.status.success() {
        let err = crate::exec::decode_text(&out.stderr);
        let last = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or_default();
        return Err(Error::Command {
            command: "rustup-init".into(),
            code: out.status.code(),
            stderr: crate::redact::redact(last.trim()),
        });
    }
    // gh-runner doit pouvoir mettre à jour la chaîne et remplir le cache de cargo.
    let t = tools.to_string_lossy().into_owned();
    tool(
        "icacls.exe",
        &[
            &t,
            "/grant",
            &format!("{SERVICE_ACCOUNT}:(OI)(CI)M"),
            "/T",
            "/Q",
        ],
    )?;
    Ok(())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ensure_account() -> Result<()> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::NetworkManagement::NetManagement::{
        NetUserAdd, NetUserSetInfo, UF_DONT_EXPIRE_PASSWD, UF_PASSWD_CANT_CHANGE, UF_SCRIPT,
        USER_INFO_1, USER_INFO_1003, USER_PRIV_USER,
    };
    const NERR_USER_EXISTS: u32 = 2224;

    let password = WindowsCredentialStore
        .get(ACCOUNT_PASSWORD_KEY)?
        .ok_or_else(|| Error::Secrets("mot de passe du compte de service introuvable".into()))?;
    let mut name = wide(SERVICE_ACCOUNT);
    let mut pw = wide(password.expose_secret());
    let mut comment = wide("Compte des runners GitHub Actions (RunnerDeck)");

    let info = USER_INFO_1 {
        usri1_name: PWSTR(name.as_mut_ptr()),
        usri1_password: PWSTR(pw.as_mut_ptr()),
        usri1_password_age: 0,
        usri1_priv: USER_PRIV_USER,
        usri1_home_dir: PWSTR::null(),
        usri1_comment: PWSTR(comment.as_mut_ptr()),
        usri1_flags: UF_SCRIPT | UF_DONT_EXPIRE_PASSWD | UF_PASSWD_CANT_CHANGE,
        usri1_script_path: PWSTR::null(),
    };
    let status = unsafe { NetUserAdd(PCWSTR::null(), 1, &info as *const _ as *const u8, None) };
    if status == NERR_USER_EXISTS {
        // Compte déjà là : on aligne son mot de passe sur celui du Gestionnaire d'identification.
        let info = USER_INFO_1003 {
            usri1003_password: PWSTR(pw.as_mut_ptr()),
        };
        let status = unsafe {
            NetUserSetInfo(
                PCWSTR::null(),
                PCWSTR(name.as_ptr()),
                1003,
                &info as *const _ as *const u8,
                None,
            )
        };
        if status != 0 {
            return Err(Error::Helper(format!(
                "mise à jour du compte {SERVICE_ACCOUNT} impossible (code {status})"
            )));
        }
    } else if status != 0 {
        return Err(Error::Helper(format!(
            "création du compte {SERVICE_ACCOUNT} impossible (code {status})"
        )));
    }
    pw.iter_mut().for_each(|c| *c = 0);

    add_account_rights(
        SERVICE_ACCOUNT,
        &[
            "SeServiceLogonRight",
            "SeDenyInteractiveLogonRight",
            "SeDenyRemoteInteractiveLogonRight",
        ],
    )?;
    // Masque le compte sur l'écran de connexion.
    let _ = tool(
        "reg.exe",
        &[
            "add",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList",
            "/v",
            SERVICE_ACCOUNT,
            "/t",
            "REG_DWORD",
            "/d",
            "0",
            "/f",
        ],
    );
    Ok(())
}

fn add_account_rights(account: &str, rights: &[&str]) -> Result<()> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::STATUS_SUCCESS;
    use windows::Win32::Security::Authentication::Identity::{
        LsaAddAccountRights, LsaClose, LsaOpenPolicy, LSA_HANDLE, LSA_OBJECT_ATTRIBUTES,
        LSA_UNICODE_STRING, POLICY_CREATE_ACCOUNT, POLICY_LOOKUP_NAMES,
    };
    use windows::Win32::Security::{LookupAccountNameW, PSID, SID_NAME_USE};

    // SID du compte.
    let name = wide(account);
    let mut sid_len = 0u32;
    let mut dom_len = 0u32;
    let mut use_ = SID_NAME_USE::default();
    unsafe {
        let _ = LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(name.as_ptr()),
            None,
            &mut sid_len,
            None,
            &mut dom_len,
            &mut use_,
        );
    }
    let mut sid = vec![0u8; sid_len as usize];
    let mut dom = vec![0u16; dom_len as usize];
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(name.as_ptr()),
            Some(PSID(sid.as_mut_ptr() as _)),
            &mut sid_len,
            Some(PWSTR(dom.as_mut_ptr())),
            &mut dom_len,
            &mut use_,
        )
        .map_err(|e| Error::Helper(format!("SID de {account} introuvable : {e}")))?;
    }

    let attrs = LSA_OBJECT_ATTRIBUTES::default();
    let mut policy = LSA_HANDLE::default();
    let st = unsafe {
        LsaOpenPolicy(
            None,
            &attrs,
            (POLICY_CREATE_ACCOUNT | POLICY_LOOKUP_NAMES) as u32,
            &mut policy,
        )
    };
    if st != STATUS_SUCCESS {
        return Err(Error::Helper(format!(
            "stratégie de sécurité inaccessible ({:#x})",
            st.0
        )));
    }
    let mut buffers: Vec<Vec<u16>> = rights.iter().map(|r| r.encode_utf16().collect()).collect();
    let strings: Vec<LSA_UNICODE_STRING> = buffers
        .iter_mut()
        .map(|b| LSA_UNICODE_STRING {
            Length: (b.len() * 2) as u16,
            MaximumLength: (b.len() * 2) as u16,
            Buffer: PWSTR(b.as_mut_ptr()),
        })
        .collect();
    let st = unsafe { LsaAddAccountRights(policy, PSID(sid.as_mut_ptr() as _), &strings) };
    unsafe {
        let _ = LsaClose(policy);
    }
    if st != STATUS_SUCCESS {
        return Err(Error::Helper(format!(
            "droits du compte {account} non attribués ({:#x})",
            st.0
        )));
    }
    Ok(())
}

fn install_service(service: &str, display_name: &str, dir: &Path, user_sid: &str) -> Result<()> {
    let password = WindowsCredentialStore
        .get(ACCOUNT_PASSWORD_KEY)?
        .ok_or_else(|| Error::Secrets("mot de passe du compte de service introuvable".into()))?;

    // Le compte du service doit pouvoir écrire dans tout le dossier (_work, _diag, mises à jour).
    let d = dir.to_string_lossy().into_owned();
    tool(
        "icacls.exe",
        &[
            &d,
            "/grant",
            &format!("{SERVICE_ACCOUNT}:(OI)(CI)M"),
            "/T",
            "/Q",
        ],
    )?;

    // Source du journal des événements utilisée par RunnerService.exe (sa création demande l'admin).
    let _ = tool(
        "reg.exe",
        &[
            "add",
            r"HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\ActionsRunnerService",
            "/v",
            "EventMessageFile",
            "/t",
            "REG_EXPAND_SZ",
            "/d",
            r"%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll",
            "/f",
        ],
    );

    let mgr = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let info = ServiceInfo {
        name: OsString::from(service),
        display_name: OsString::from(display_name),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: dir.join("bin").join("RunnerService.exe"),
        launch_arguments: vec![],
        dependencies: vec![],
        account_name: Some(OsString::from(format!(r".\{SERVICE_ACCOUNT}"))),
        account_password: Some(OsString::from(password.expose_secret())),
    };
    let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS;
    let svc = mgr.create_service(&info, access).map_err(svc_err)?;
    let _ = svc.set_description("Runner GitHub Actions installé par RunnerDeck");
    let _ = svc.set_delayed_auto_start(true);
    let restart = ScAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(60),
    };
    let _ = svc.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart.clone(), restart.clone(), restart]),
    });

    // L'utilisateur de l'appli peut démarrer, arrêter et interroger ce service sans UAC.
    let sddl = tool("sc.exe", &["sdshow", service])?;
    let sddl = sddl
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("D:"))
        .unwrap_or_default()
        .to_owned();
    if !sddl.is_empty() {
        tool(
            "sc.exe",
            &["sdset", service, &add_user_ace(&sddl, user_sid)],
        )?;
    }

    svc.start::<&OsStr>(&[]).map_err(svc_err)?;
    Ok(())
}

fn uninstall_service(service: &str) -> Result<()> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    let svc = match mgr.open_service(service, access) {
        Ok(s) => s,
        // Service déjà absent : rien à faire.
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => return Ok(()),
        Err(e) => return Err(svc_err(e)),
    };
    if svc.query_status().map_err(svc_err)?.current_state != ServiceState::Stopped {
        let _ = svc.stop();
        for _ in 0..30 {
            if svc
                .query_status()
                .map(|s| s.current_state == ServiceState::Stopped)
                .unwrap_or(true)
            {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    svc.delete().map_err(svc_err)
}
