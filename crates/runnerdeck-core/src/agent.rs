//! Mesure des runners d'une machine Linux, depuis le conteneur agent.
//!
//! Le conteneur partage les processus de la machine (`pid: host`) et voit ses fichiers en lecture
//! seule. Aucun réglage : les runners sont trouvés par leur processus `Runner.Listener`.
//!
//! - Service systemd (`svc.sh`) : compteurs de son cgroup v2, sinon somme de ses processus.
//! - Runner lancé à la main (`run.sh`) : somme des descendants de `Runner.Listener`.
//!
//! Le reste (conteneurs des jobs, pourcentages) est commun avec les runners WSL (`usage.rs`).

use crate::github::Scope;
use crate::inventory::{LocalRunner, RunnerKind};
use crate::relay::MachineSystem;
use crate::usage::{parse_sample, Host, RunnerUsage, ServiceSample, WslSample, WslSampler};
use crate::Result;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

/// Où lire la machine : `/proc`, les cgroups et la racine de ses fichiers.
#[derive(Debug, Clone)]
pub struct Roots {
    pub proc: PathBuf,
    pub cgroup: PathBuf,
    pub files: PathBuf,
}

impl Default for Roots {
    fn default() -> Self {
        Self {
            proc: "/proc".into(),
            cgroup: "/sys/fs/cgroup".into(),
            files: "/host".into(),
        }
    }
}

impl Roots {
    fn file(&self, path: &str) -> PathBuf {
        self.files.join(path.trim_start_matches('/'))
    }

    /// Nom de la machine (celui du conteneur n'aurait pas de sens).
    pub fn hostname(&self) -> Option<String> {
        let name = fs::read_to_string(self.file("/etc/hostname")).ok()?;
        Some(name.trim().to_owned()).filter(|n| !n.is_empty())
    }

    /// Les noyaux WSL portent « microsoft » dans leur version.
    pub fn system(&self) -> MachineSystem {
        let release = fs::read_to_string(self.proc.join("sys/kernel/osrelease"));
        if release.is_ok_and(|r| r.to_ascii_lowercase().contains("microsoft")) {
            MachineSystem::Wsl
        } else {
            MachineSystem::Linux
        }
    }
}

#[derive(Debug)]
struct Proc {
    parent: u32,
    comm: String,
    /// Temps CPU, enfants terminés compris, en tics.
    ticks: u64,
}

/// `/proc/<pid>/stat` : le nom est entre parenthèses et peut contenir n'importe quoi.
fn parse_stat(text: &str) -> Option<Proc> {
    let (head, tail) = text.rsplit_once(')')?;
    let comm = head.split_once('(')?.1.to_owned();
    let f: Vec<&str> = tail.split_whitespace().collect();
    let n = |i: usize| f.get(i)?.parse::<u64>().ok();
    Some(Proc {
        parent: n(1)? as u32,
        comm,
        ticks: n(11)? + n(12)? + n(13)? + n(14)?,
    })
}

fn processes(roots: &Roots) -> Result<HashMap<u32, Proc>> {
    let mut out = HashMap::new();
    for entry in fs::read_dir(&roots.proc)?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        // Un processus peut disparaître entre la liste et la lecture.
        let stat = fs::read(entry.path().join("stat")).unwrap_or_default();
        if let Some(p) = parse_stat(&String::from_utf8_lossy(&stat)) {
            out.insert(pid, p);
        }
    }
    Ok(out)
}

fn descendants(root: u32, all: &HashMap<u32, Proc>) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, p) in all {
        children.entry(p.parent).or_default().push(*pid);
    }
    let mut out = vec![root];
    let mut seen = HashSet::from([root]);
    let mut i = 0;
    while i < out.len() {
        for c in children.get(&out[i]).into_iter().flatten() {
            if seen.insert(*c) {
                out.push(*c);
            }
        }
        i += 1;
    }
    out
}

/// Chemin du processus dans les cgroups : ligne « 0:: » (v2), sinon celle de systemd (v1).
fn cgroup_path(text: &str) -> Option<&str> {
    let find = |prefix: &str| {
        text.lines()
            .filter_map(|l| l.split_once(':').map(|(_, r)| r))
            .find_map(|r| r.strip_prefix(prefix))
    };
    find("name=systemd:")
        .or_else(|| find(":"))
        .filter(|p| p.starts_with('/') && !p.contains(".."))
}

/// Dossier du runner, d'après la ligne de commande de `Runner.Listener` (`<dossier>/bin/…`).
fn runner_dir(cmdline: &str) -> Option<&str> {
    let exe = cmdline.split('\0').next()?;
    let bin = exe.strip_suffix("/Runner.Listener")?;
    let (dir, last) = bin.rsplit_once('/')?;
    // Après une mise à jour du runner, le dossier peut s'appeler « bin.2.330.0 ».
    ((last == "bin" || last.starts_with("bin.")) && dir.starts_with('/')).then_some(dir)
}

/// Nom et cible, lus dans le fichier `.runner` (précédé d'un BOM).
fn parse_identity(bytes: &[u8]) -> Option<(String, Scope)> {
    let text = String::from_utf8_lossy(bytes);
    let map: HashMap<String, serde_json::Value> =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let get = |key: &str| {
        map.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .and_then(|(_, v)| v.as_str())
    };
    let url = url::Url::parse(get("gitHubUrl")?).ok()?;
    let parts: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let scope = match parts[..] {
        [org] => Scope::Org { org: org.into() },
        [owner, repo] => Scope::Repo {
            owner: owner.into(),
            repo: repo.into(),
        },
        _ => return None,
    };
    Some((get("agentName")?.to_owned(), scope))
}

/// Étiquette que `actions/runner` pose sur ses conteneurs (voir `SAMPLE_SCRIPT` dans `usage.rs`).
fn docker_label(dot_runner: &[u8]) -> String {
    let body = dot_runner
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(dot_runner)
        .to_ascii_lowercase();
    hex::encode(Sha256::digest(body))[..6].to_owned()
}

fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(char::is_whitespace)?;
        (k == key).then(|| v.split_whitespace().next()?.parse().ok())?
    })
}

/// Temps CPU (µs) et mémoire du service, avec cgroup v2.
fn cgroup_counters(dir: &Path) -> Option<(u64, u64)> {
    let cpu = field(
        &fs::read_to_string(dir.join("cpu.stat")).ok()?,
        "usage_usec",
    )?;
    let mem = fs::read_to_string(dir.join("memory.stat")).ok()?;
    Some((
        cpu,
        field(&mem, "anon")? + field(&mem, "shmem").unwrap_or(0),
    ))
}

struct Found {
    runner: LocalRunner,
    sample: ServiceSample,
}

/// Runners en marche. `problems` reçoit ceux qu'on a vus sans pouvoir les identifier.
fn discover(roots: &Roots, ticks_per_sec: u64, problems: &mut Vec<String>) -> Result<Vec<Found>> {
    let all = processes(roots)?;
    let read = |pid: u32, name: &str| {
        fs::read(roots.proc.join(pid.to_string()).join(name))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    };
    let mut out: Vec<Found> = Vec::new();
    for (&pid, _) in all.iter().filter(|(_, p)| p.comm == "Runner.Listener") {
        let cmdline = read(pid, "cmdline");
        let Some(dir) = runner_dir(&cmdline) else {
            problems.push(format!("dossier du runner inconnu (processus {pid})"));
            continue;
        };
        let config = match fs::read(roots.file(&format!("{dir}/.runner"))) {
            Ok(c) => c,
            Err(e) => {
                problems.push(format!("{dir}/.runner illisible : {e}"));
                continue;
            }
        };
        let Some((name, scope)) = parse_identity(&config) else {
            problems.push(format!("{dir}/.runner : contenu inattendu"));
            continue;
        };
        let cgroup_text = read(pid, "cgroup");
        let service = cgroup_path(&cgroup_text).filter(|p| {
            p.rsplit('/')
                .next()
                .is_some_and(|u| u.starts_with("actions.runner.") && u.ends_with(".service"))
        });
        let pids: Vec<u32> = match service {
            Some(s) => all
                .keys()
                .copied()
                .filter(|p| {
                    cgroup_path(&read(*p, "cgroup")).is_some_and(|c| {
                        c.strip_prefix(s)
                            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
                    })
                })
                .collect(),
            None => descendants(pid, &all),
        };
        let counters =
            service.and_then(|s| cgroup_counters(&roots.cgroup.join(s.trim_start_matches('/'))));
        let (cpu_usec, memory) = counters.unwrap_or_else(|| {
            let ticks: u64 = pids
                .iter()
                .filter_map(|p| all.get(p))
                .map(|p| p.ticks)
                .sum();
            let kib: u64 = pids
                .iter()
                .filter_map(|p| field(&read(*p, "status"), "RssAnon:"))
                .sum();
            (ticks * 1_000_000 / ticks_per_sec, kib * 1024)
        });
        let working = pids
            .iter()
            .any(|p| all.get(p).is_some_and(|p| p.comm == "Runner.Worker"));
        out.push(Found {
            runner: LocalRunner {
                name,
                kind: RunnerKind::Wsl,
                scope,
                labels: vec![],
                dir: dir.to_owned(),
                // Sert de clé pour comparer deux mesures : le numéro change si le runner redémarre.
                service: format!("{dir}#{pid}"),
            },
            sample: ServiceSample {
                cpu_usec,
                memory,
                label: working.then(|| docker_label(&config)),
            },
        });
    }
    out.sort_by(|a, b| a.runner.dir.cmp(&b.runner.dir));
    Ok(out)
}

/// Sortie d'une commande Docker, vide si elle échoue ou tarde.
async fn docker(args: &[&str]) -> String {
    let run = Command::new("docker")
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(10), run).await {
        Ok(Ok(out)) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    }
}

/// Conteneurs en marche et leur consommation, au format de `parse_sample`.
async fn containers() -> String {
    let list = docker(&["ps", "--no-trunc", "--format",
        "ctr {{.ID}}\t{{.Label \"com.docker.compose.project.working_dir\"}}\t{{.Mounts}}\t{{.Labels}}"])
        .await;
    if list.is_empty() {
        return list;
    }
    let stats = docker(&[
        "stats",
        "--no-stream",
        "--no-trunc",
        "--format",
        "stat {{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}",
    ])
    .await;
    format!("{list}\n{stats}")
}

pub struct Agent {
    roots: Roots,
    host: Host,
    sampler: WslSampler,
    ticks_per_sec: u64,
}

/// Une mesure, et les runners vus mais non mesurés.
pub struct Measure {
    pub runners: Vec<RunnerUsage>,
    pub problems: Vec<String>,
}

impl Agent {
    pub fn new(roots: Roots) -> Self {
        Self {
            roots,
            host: Host::current(),
            sampler: WslSampler::default(),
            // USER_HZ vaut 100 sur toutes les architectures que Docker prend en charge.
            ticks_per_sec: 100,
        }
    }

    pub async fn measure(&mut self) -> Result<Measure> {
        let uptime = fs::read_to_string(self.roots.proc.join("uptime"))?;
        let mut problems = Vec::new();
        let found = discover(&self.roots, self.ticks_per_sec, &mut problems)?;
        let docker = if found.iter().any(|f| f.sample.label.is_some()) {
            containers().await
        } else {
            String::new()
        };
        let (runners, samples): (Vec<_>, Vec<_>) =
            found.into_iter().map(|f| (f.runner, f.sample)).unzip();
        let time = uptime.split_whitespace().next().unwrap_or_default();
        let mut sample: WslSample = parse_sample(&format!("time {time}\n{docker}"))
            .ok_or_else(|| crate::Error::Invalid("/proc/uptime illisible".into()))?;
        sample.services = samples.into_iter().enumerate().collect();
        Ok(Measure {
            runners: self.sampler.compute(&runners, &sample, &self.host),
            problems,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lecture_des_formats() {
        let p = parse_stat("12 (a) b) S 7 1 1 0 -1 0 0 0 0 0 100 20 30 4 20 0").unwrap();
        assert_eq!((p.parent, p.comm.as_str(), p.ticks), (7, "a) b", 154));
        assert_eq!(
            cgroup_path("0::/system.slice/a.service\n"),
            Some("/system.slice/a.service")
        );
        assert_eq!(
            cgroup_path("5:cpu:/x\n1:name=systemd:/system.slice/b\n0::/\n"),
            Some("/system.slice/b")
        );
        assert_eq!(cgroup_path("0::/../a\n"), None);
        assert_eq!(
            runner_dir("/home/p/r/bin/Runner.Listener\0run\0"),
            Some("/home/p/r")
        );
        assert_eq!(
            runner_dir("/opt/r/bin.2.330.0/Runner.Listener"),
            Some("/opt/r")
        );
        assert_eq!(runner_dir("./bin/Runner.Listener"), None);
        let id = |url: &str| {
            parse_identity(
                format!(
                    "\u{feff}{{\"agentId\": 3, \"AgentName\": \"g\", \"gitHubUrl\": \"{url}\"}}"
                )
                .as_bytes(),
            )
        };
        assert_eq!(
            id("https://github.com/powange/app/").unwrap().1.label(),
            "powange/app"
        );
        assert_eq!(
            id("https://github.com/acme").unwrap().1,
            Scope::Org { org: "acme".into() }
        );
        assert!(id("https://github.com/enterprises/a/b").is_none());
    }

    /// Fausse machine : un runner en service (cgroup v2), un autre lancé à la main.
    #[test]
    fn decouverte() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let p = tmp.path().join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        let svc = "/system.slice/actions.runner.powange-app.g-1.service";
        let process = |pid: u32, parent: u32, comm: &str, cmd: &str, cgroup: &str, ticks: u32| {
            write(
                &format!("proc/{pid}/stat"),
                &format!("{pid} ({comm}) S {parent} 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0"),
            );
            write(&format!("proc/{pid}/cmdline"), cmd);
            write(&format!("proc/{pid}/cgroup"), &format!("0::{cgroup}\n"));
            write(&format!("proc/{pid}/status"), "RssAnon:\t    1024 kB\n");
        };
        process(10, 1, "node", "node", svc, 5);
        process(
            11,
            10,
            "Runner.Listener",
            "/opt/g1/bin/Runner.Listener\0run",
            svc,
            5,
        );
        process(12, 11, "Runner.Worker", "x", svc, 5);
        let session = "/user.slice/session-3.scope";
        process(
            20,
            1,
            "Runner.Listener",
            "/home/p/g2/bin/Runner.Listener\0run",
            session,
            100,
        );
        process(21, 20, "Runner.Worker", "x", session, 50);
        process(22, 1, "firefox", "x", session, 9000);
        process(
            30,
            1,
            "Runner.Listener",
            "/absent/bin/Runner.Listener",
            session,
            1,
        );
        write(
            "cg/system.slice/actions.runner.powange-app.g-1.service/cpu.stat",
            "usage_usec 777\n",
        );
        write(
            "cg/system.slice/actions.runner.powange-app.g-1.service/memory.stat",
            "anon 1000\nfile 9\nshmem 24\n",
        );
        for (dir, name) in [("opt/g1", "g-1"), ("home/p/g2", "g-2")] {
            write(
                &format!("host/{dir}/.runner"),
                &format!(
                    "{{\"agentName\":\"{name}\",\"gitHubUrl\":\"https://github.com/powange/app\"}}"
                ),
            );
        }
        write("host/etc/hostname", "geekom\n");
        write("proc/sys/kernel/osrelease", "6.8.0-generic\n");
        let roots = Roots {
            proc: tmp.path().join("proc"),
            cgroup: tmp.path().join("cg"),
            files: tmp.path().join("host"),
        };
        assert_eq!(roots.hostname().as_deref(), Some("geekom"));
        assert_eq!(roots.system(), MachineSystem::Linux);
        write(
            "proc/sys/kernel/osrelease",
            "6.6.87.2-microsoft-standard-WSL2\n",
        );
        assert_eq!(roots.system(), MachineSystem::Wsl);

        let mut problems = vec![];
        let found = discover(&roots, 100, &mut problems).unwrap();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(found.len(), 2);
        // Trié par dossier : g-2 (/home) puis g-1 (/opt).
        assert_eq!(found[0].runner.name, "g-2");
        assert_eq!(
            (found[0].sample.cpu_usec, found[0].sample.memory),
            (1_500_000, 2 << 20)
        );
        assert!(found[0].sample.label.is_some());
        assert_eq!(found[1].runner.name, "g-1");
        assert_eq!(
            (found[1].sample.cpu_usec, found[1].sample.memory),
            (777, 1024)
        );

        // Sans cgroup v2, on additionne les trois processus du service.
        fs::remove_dir_all(tmp.path().join("cg")).unwrap();
        let found = discover(&roots, 100, &mut vec![]).unwrap();
        assert_eq!(
            (found[1].sample.cpu_usec, found[1].sample.memory),
            (150_000, 3 << 20)
        );
    }

    #[test]
    fn etiquette_docker() {
        assert_eq!(
            docker_label(b"\xEF\xBB\xBF{\"AgentName\": \"PC\"}"),
            docker_label(b"{\"agentname\": \"pc\"}")
        );
    }
}
