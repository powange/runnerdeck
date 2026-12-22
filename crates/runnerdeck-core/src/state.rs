//! Calcul de l'état affiché de chaque runner, à partir des services locaux et de l'API GitHub.

use crate::github::{GhRunner, Job, Scope};
use crate::inventory::{LocalRunner, RunnerKind};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// En ligne et en train d'exécuter un job.
    Busy,
    /// En ligne, libre.
    Idle,
    /// Service démarré (ou runner distant) mais hors ligne côté GitHub.
    Offline,
    /// Service arrêté.
    Stopped,
    /// Service démarré mais runner absent chez GitHub.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    Wsl,
    Windows,
    /// Runner d'une autre machine (GEEKOM…), en lecture seule.
    Remote,
}

/// Système sur lequel tourne le runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum System {
    Windows,
    Linux,
    /// Linux dans WSL. GitHub ne fait pas la différence avec un Linux ordinaire : un runner
    /// distant n'a cette valeur que si une autre source la donne.
    Wsl,
    Macos,
}

impl System {
    /// D'après le champ `os` de l'API GitHub (« Linux », « Windows », « macOS »).
    /// `None` si GitHub ne le connaît pas (« unknown » avant la première connexion).
    pub fn from_github(os: &str) -> Option<Self> {
        let os = os.to_ascii_lowercase();
        if os.starts_with("win") {
            Some(Self::Windows)
        } else if os.starts_with("linux") {
            Some(Self::Linux)
        } else if os.starts_with("mac") || os.starts_with("osx") {
            Some(Self::Macos)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunnerView {
    pub name: String,
    pub kind: ViewKind,
    pub system: Option<System>,
    pub scope: Scope,
    pub scope_label: String,
    pub labels: Vec<String>,
    pub status: Status,
    pub local: bool,
    pub github_id: Option<u64>,
    /// Job en cours, si le runner est occupé et que GitHub l'a trouvé.
    pub job: Option<JobInfo>,
}

/// Job en cours sur un runner occupé.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobInfo {
    pub workflow: String,
    pub name: String,
    pub branch: Option<String>,
    pub url: Option<String>,
    /// Début du job (ISO 8601, UTC) : l'interface en tire la durée.
    pub started_at: Option<String>,
}

/// Associe à chaque runner occupé le job en cours qui porte son nom, dans la même cible.
pub fn attach_jobs(views: &mut [RunnerView], jobs: &HashMap<Scope, Vec<Job>>) {
    for v in views.iter_mut().filter(|v| v.status == Status::Busy) {
        let Some(job) = jobs.get(&v.scope).and_then(|list| {
            list.iter()
                .find(|j| j.runner_name.as_deref() == Some(&v.name))
        }) else {
            continue;
        };
        v.job = Some(JobInfo {
            workflow: job.workflow_name.clone().unwrap_or_default(),
            name: job.name.clone(),
            branch: job.head_branch.clone(),
            url: job.html_url.clone(),
            started_at: job.started_at.clone(),
        });
    }
}

fn gh_status(r: &GhRunner) -> Status {
    match (r.status.as_str(), r.busy) {
        ("online", true) => Status::Busy,
        ("online", false) => Status::Idle,
        _ => Status::Offline,
    }
}

/// Fusionne l'inventaire local (avec l'état de chaque service, dans le même ordre) et les
/// listes GitHub par cible. `gh` peut ne pas contenir une cible si l'API n'a pas répondu.
pub fn merge(
    local: &[LocalRunner],
    active: &[bool],
    gh: &HashMap<Scope, Vec<GhRunner>>,
) -> Vec<RunnerView> {
    let mut views = Vec::new();
    for (i, r) in local.iter().enumerate() {
        let remote = gh
            .get(&r.scope)
            .and_then(|list| list.iter().find(|g| g.name == r.name));
        let status = if !active.get(i).copied().unwrap_or(false) {
            Status::Stopped
        } else {
            match (gh.contains_key(&r.scope), remote) {
                (_, Some(g)) => gh_status(g),
                (true, None) => Status::Unknown,
                (false, None) => Status::Offline,
            }
        };
        views.push(RunnerView {
            name: r.name.clone(),
            kind: match r.kind {
                RunnerKind::Wsl => ViewKind::Wsl,
                RunnerKind::Windows => ViewKind::Windows,
            },
            system: Some(match r.kind {
                RunnerKind::Wsl => System::Wsl,
                RunnerKind::Windows => System::Windows,
            }),
            scope: r.scope.clone(),
            scope_label: r.scope.label(),
            labels: remote
                .map(|g| g.labels.iter().map(|l| l.name.clone()).collect())
                .unwrap_or_else(|| r.labels.clone()),
            status,
            local: true,
            github_id: remote.map(|g| g.id),
            job: None,
        });
    }
    let mut scopes: Vec<&Scope> = gh.keys().collect();
    scopes.sort_by_key(|s| s.label());
    for scope in scopes {
        for g in &gh[scope] {
            if local.iter().any(|r| &r.scope == scope && r.name == g.name) {
                continue;
            }
            views.push(RunnerView {
                name: g.name.clone(),
                kind: ViewKind::Remote,
                system: System::from_github(&g.os),
                scope: scope.clone(),
                scope_label: scope.label(),
                labels: g.labels.iter().map(|l| l.name.clone()).collect(),
                status: gh_status(g),
                local: false,
                github_id: Some(g.id),
                job: None,
            });
        }
    }
    views
}

/// Résumé pour l'infobulle : (occupés, libres).
pub fn summary(views: &[RunnerView]) -> (usize, usize) {
    let busy = views
        .iter()
        .filter(|v| v.local && v.status == Status::Busy)
        .count();
    let idle = views
        .iter()
        .filter(|v| v.local && v.status == Status::Idle)
        .count();
    (busy, idle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::Label;

    fn scope() -> Scope {
        Scope::Repo {
            owner: "powange".into(),
            repo: "app".into(),
        }
    }
    fn local(name: &str) -> LocalRunner {
        LocalRunner {
            name: name.into(),
            kind: RunnerKind::Wsl,
            scope: scope(),
            labels: vec!["pc".into()],
            dir: String::new(),
            service: String::new(),
        }
    }
    fn gh(id: u64, name: &str, status: &str, busy: bool) -> GhRunner {
        GhRunner {
            id,
            name: name.into(),
            os: "Linux".into(),
            status: status.into(),
            busy,
            labels: vec![Label { name: "pc".into() }],
        }
    }

    #[test]
    fn fusion() {
        let locals = vec![local("a"), local("b"), local("c"), local("d")];
        let active = vec![true, true, false, true];
        let mut map = HashMap::new();
        map.insert(
            scope(),
            vec![
                gh(1, "a", "online", true),
                gh(2, "b", "online", false),
                gh(3, "c", "offline", false),
                gh(9, "geekom-1", "online", true),
            ],
        );
        let v = merge(&locals, &active, &map);
        let st: Vec<_> = v.iter().map(|v| (v.name.as_str(), v.status)).collect();
        assert_eq!(
            st,
            vec![
                ("a", Status::Busy),
                ("b", Status::Idle),
                ("c", Status::Stopped),
                ("d", Status::Unknown),
                ("geekom-1", Status::Busy)
            ]
        );
        assert_eq!(v[4].kind, ViewKind::Remote);
        // Local : le type d'installation fait foi. Distant : ce que dit GitHub.
        assert_eq!(v[0].system, Some(System::Wsl));
        assert_eq!(v[4].system, Some(System::Linux));
        // Le runner distant, occupé lui aussi, ne compte pas.
        assert_eq!(summary(&v), (1, 1));
    }

    #[test]
    fn systeme_selon_github() {
        for (os, expected) in [
            ("Linux", Some(System::Linux)),
            ("Windows", Some(System::Windows)),
            ("macOS", Some(System::Macos)),
            ("unknown", None),
            ("", None),
        ] {
            assert_eq!(System::from_github(os), expected, "{os}");
        }
        assert_eq!(serde_json::to_string(&System::Wsl).unwrap(), "\"wsl\"");
    }

    #[test]
    fn job_en_cours() {
        let mut map = HashMap::new();
        map.insert(
            scope(),
            vec![gh(1, "a", "online", true), gh(2, "b", "online", false)],
        );
        let mut v = merge(&[local("a"), local("b")], &[true, true], &map);
        let job = |runner: &str| Job {
            id: 5,
            name: "build".into(),
            status: "in_progress".into(),
            started_at: Some("2026-12-21T16:00:00Z".into()),
            runner_name: Some(runner.into()),
            html_url: None,
            workflow_name: Some("CI".into()),
            head_branch: Some("main".into()),
        };
        let mut jobs = HashMap::new();
        jobs.insert(scope(), vec![job("a"), job("b")]);
        attach_jobs(&mut v, &jobs);
        let j = v[0].job.as_ref().unwrap();
        assert_eq!((j.workflow.as_str(), j.name.as_str()), ("CI", "build"));
        // b est libre côté GitHub : pas de job affiché.
        assert!(v[1].job.is_none());
    }

    #[test]
    fn api_indisponible() {
        let v = merge(&[local("a")], &[true], &HashMap::new());
        assert_eq!(v[0].status, Status::Offline);
    }
}
