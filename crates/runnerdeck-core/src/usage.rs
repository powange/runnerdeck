//! CPU et mémoire consommés par chaque runner de ce PC.
//!
//! L'agent des autres machines (`agent.rs`) réutilise le calcul et le rattachement des conteneurs.
//!
//! - WSL : le cgroup du service systemd donne le temps CPU et la mémoire du runner et de tout ce
//!   qu'il lance. Les conteneurs d'un job tournent hors de ce cgroup : on les rattache au runner
//!   (voir `owns_container`) et on ajoute les chiffres de `docker stats`.
//! - Windows : somme de l'arbre de processus du service. La liste vient de
//!   `NtQuerySystemInformation`, seule source lisible sans élévation pour les processus d'un autre
//!   compte (`gh-runner`).
//!
//! Tout est ramené au PC entier : 100 % de CPU = tous les cœurs occupés, comme dans le
//! Gestionnaire des tâches.

use crate::exec::Exec;
use crate::inventory::LocalRunner;
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Puissance du PC, pour exprimer les mesures en pourcentage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Host {
    pub cores: usize,
    /// Mémoire physique, en octets (None si elle est inconnue).
    pub memory: Option<u64>,
}

impl Host {
    pub fn current() -> Self {
        Self {
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
            memory: total_memory(),
        }
    }

    /// Part du PC utilisée par `cpu_secs` secondes de CPU consommées pendant `elapsed` secondes.
    fn cpu_percent(&self, cpu_secs: f64, elapsed: f64) -> f64 {
        (cpu_secs / elapsed / self.cores as f64 * 100.0).clamp(0.0, 100.0)
    }

    fn memory_percent(&self, bytes: u64) -> Option<f64> {
        self.memory
            .filter(|t| *t > 0)
            .map(|t| (bytes as f64 / t as f64 * 100.0).min(100.0))
    }
}

/// Consommation d'un runner, pour l'interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunnerUsage {
    pub scope_label: String,
    pub name: String,
    /// Pourcentage du CPU du PC. None à la première mesure : il en faut deux.
    pub cpu: Option<f64>,
    /// Octets.
    pub memory: u64,
    pub memory_percent: Option<f64>,
    /// Conteneurs Docker comptés dans ces chiffres.
    pub containers: u32,
}

// ---------------------------------------------------------------------------------------- WSL

/// Un `docker stats` prend environ deux secondes ; au-delà de ce délai, on abandonne la mesure.
const WSL_TIMEOUT: Duration = Duration::from_secs(25);

/// Arguments : racine des cgroups, racine de proc, puis service et dossier de chaque runner.
///
/// Avec cgroup v2, les compteurs du service sont lus directement. Avec l'ancienne hiérarchie
/// (certains noyaux WSL), on additionne les processus du service ; `cutime` et `cstime` gardent la
/// trace de ceux qui sont déjà terminés.
///
/// Docker n'est interrogé que si un job tourne (processus `Runner.Worker`).
const SAMPLE_SCRIPT: &str = r#"
export LC_ALL=C
cgroot="$1"; proc="$2"; shift 2
clk=$(getconf CLK_TCK)
read -r up _ < "$proc/uptime"
echo "time $up"
files() { for p in $pids; do printf '%s ' "$proc/$p/$1"; done; }
i=0; jobs=0
while [ $# -ge 2 ]; do
  svc="$1"; dir="$2"; shift 2
  cg=$(systemctl show -p ControlGroup --value -- "$svc" 2>/dev/null)
  pids=
  if [ -n "$cg" ]; then
    for base in "$cgroot$cg" "$cgroot/systemd$cg" "$cgroot/unified$cg"; do
      [ -r "$base/cgroup.procs" ] && { pids=$(cat "$base/cgroup.procs"); break; }
    done
  fi
  if [ -n "$pids" ]; then
    if [ -r "$cgroot$cg/cpu.stat" ] && [ -r "$cgroot$cg/memory.stat" ]; then
      cpu=$(awk '$1=="usage_usec"{print $2}' "$cgroot$cg/cpu.stat")
      mem=$(awk '$1=="anon"||$1=="shmem"{s+=$2} END{printf "%.0f", s}' "$cgroot$cg/memory.stat")
    else
      cpu=$(cat $(files stat) 2>/dev/null | awk -v c="$clk" '{sub(/^.*\) /,""); s+=$12+$13+$14+$15} END{printf "%.0f", s*1000000/c}')
      mem=$(cat $(files status) 2>/dev/null | awk '$1=="RssAnon:"{s+=$2} END{printf "%.0f", s*1024}')
    fi
    label=-
    if cat $(files comm) 2>/dev/null | grep -qx Runner.Worker; then
      jobs=1
      # Étiquette posée par actions/runner sur ses conteneurs : condensé du fichier .runner,
      # sans BOM et en minuscules (DockerCommandManager.cs).
      [ -r "$dir/.runner" ] && label=$(sed '1s/^\xEF\xBB\xBF//' "$dir/.runner" | tr 'A-Z' 'a-z' | sha256sum | cut -c1-6)
    fi
    echo "svc $i ${cpu:-0} ${mem:-0} $label"
  fi
  i=$((i + 1))
done
if [ "$jobs" = 1 ]; then
  list=$(runuser -u runner -- timeout 5 docker ps --no-trunc --format 'ctr {{.ID}}{{"\t"}}{{.Label "com.docker.compose.project.working_dir"}}{{"\t"}}{{.Mounts}}{{"\t"}}{{.Labels}}' 2>/dev/null)
  if [ -n "$list" ]; then
    printf '%s\n' "$list"
    runuser -u runner -- timeout 10 docker stats --no-stream --no-trunc --format 'stat {{.ID}}{{"\t"}}{{.CPUPerc}}{{"\t"}}{{.MemUsage}}' 2>/dev/null
  fi
fi
exit 0
"#;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct ServiceSample {
    pub(crate) cpu_usec: u64,
    pub(crate) memory: u64,
    /// Étiquette Docker du runner, si un job tourne.
    pub(crate) label: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Container {
    id: String,
    compose_dir: String,
    mounts: Vec<String>,
    labels: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct WslSample {
    /// Secondes depuis le démarrage de la VM.
    pub(crate) time: f64,
    pub(crate) services: HashMap<usize, ServiceSample>,
    containers: Vec<Container>,
    /// Par conteneur : cœurs occupés (1.0 = un cœur) et octets.
    stats: HashMap<String, (f64, u64)>,
}

/// « 1.5GiB », « 512MiB », « 0B » en octets.
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s.find(|c: char| c.is_ascii_alphabetic())?;
    let value: f64 = s[..split].trim().parse().ok()?;
    let factor: f64 = match &s[split..] {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1024f64.powi(2),
        "GiB" => 1024f64.powi(3),
        "TiB" => 1024f64.powi(4),
        _ => return None,
    };
    Some((value * factor) as u64)
}

pub(crate) fn parse_sample(text: &str) -> Option<WslSample> {
    let mut out = WslSample::default();
    let mut timed = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        let Some((tag, rest)) = line.split_once(' ') else {
            continue;
        };
        match tag {
            "time" => {
                out.time = rest.trim().parse().ok()?;
                timed = true;
            }
            "svc" => {
                let f: Vec<&str> = rest.split_whitespace().collect();
                let [i, cpu, mem, label] = f[..] else {
                    continue;
                };
                let (Ok(i), Ok(cpu_usec), Ok(memory)) = (i.parse(), cpu.parse(), mem.parse())
                else {
                    continue;
                };
                out.services.insert(
                    i,
                    ServiceSample {
                        cpu_usec,
                        memory,
                        label: (label != "-").then(|| label.to_owned()),
                    },
                );
            }
            "ctr" => {
                let mut f = rest.splitn(4, '\t');
                let mut next = || f.next().unwrap_or_default();
                let list = |s: &str| s.split(',').map(str::to_owned).collect::<Vec<_>>();
                out.containers.push(Container {
                    id: next().to_owned(),
                    compose_dir: next().to_owned(),
                    mounts: list(next()),
                    labels: list(next()),
                });
            }
            "stat" => {
                let f: Vec<&str> = rest.split('\t').collect();
                let [id, cpu, mem] = f[..] else { continue };
                let cpu = cpu.trim().trim_end_matches('%').parse::<f64>();
                let mem = mem.split('/').next().and_then(parse_size);
                if let (Ok(cpu), Some(mem)) = (cpu, mem) {
                    out.stats.insert(id.to_owned(), (cpu / 100.0, mem));
                }
            }
            _ => {}
        }
    }
    timed.then_some(out)
}

/// Ce conteneur appartient-il au runner ? Trois indices, du plus sûr au moins sûr :
/// l'étiquette posée par `actions/runner` (conteneur du job, services, actions Docker), le dossier
/// d'un projet Compose lancé par une étape, un montage du dossier du runner. Docker Desktop réécrit
/// parfois les chemins montés, d'où l'ordre.
fn owns_container(dir: &str, label: Option<&str>, c: &Container) -> bool {
    let inside = |p: &str| {
        p.strip_prefix(dir)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    label.is_some_and(|l| {
        c.labels
            .iter()
            .any(|x| x.split('=').next().unwrap_or_default() == l)
    }) || inside(&c.compose_dir)
        || c.mounts.iter().any(|m| inside(m))
}

/// Mesure les runners WSL ; garde les compteurs précédents pour calculer le pourcentage de CPU.
#[derive(Default)]
pub struct WslSampler {
    /// Par service : heure de la VM et temps CPU cumulé (µs).
    prev: HashMap<String, (f64, u64)>,
}

impl WslSampler {
    /// Oublie les mesures précédentes (après une pause, elles donneraient une moyenne trompeuse).
    pub fn reset(&mut self) {
        self.prev.clear();
    }

    /// Un seul appel à `wsl.exe` pour tous les runners. Les services arrêtés sont absents du résultat.
    pub async fn sample(
        &mut self,
        exec: &dyn Exec,
        distro: &str,
        runners: &[LocalRunner],
        host: &Host,
    ) -> Result<Vec<RunnerUsage>> {
        if runners.is_empty() {
            return Ok(vec![]);
        }
        let mut positional = vec!["/sys/fs/cgroup", "/proc"];
        for r in runners {
            crate::wsl::check_service(&r.service)?;
            crate::wsl::check_dir(&r.dir)?;
            positional.extend([r.service.as_str(), r.dir.as_str()]);
        }
        let out = crate::wsl::bash_t(
            exec,
            distro,
            "root",
            None,
            SAMPLE_SCRIPT,
            &positional,
            None,
            WSL_TIMEOUT,
        )
        .await?;
        let sample = parse_sample(&out.stdout_text())
            .ok_or_else(|| crate::Error::Wsl("mesure de la consommation illisible".into()))?;
        Ok(self.compute(runners, &sample, host))
    }

    pub(crate) fn compute(
        &mut self,
        runners: &[LocalRunner],
        sample: &WslSample,
        host: &Host,
    ) -> Vec<RunnerUsage> {
        let prev = std::mem::take(&mut self.prev);
        let mut out = Vec::new();
        for (i, r) in runners.iter().enumerate() {
            let Some(s) = sample.services.get(&i) else {
                continue;
            };
            self.prev
                .insert(r.service.clone(), (sample.time, s.cpu_usec));
            // Compteur ou horloge qui recule : service ou WSL redémarré, on attend la mesure suivante.
            let own = prev
                .get(&r.service)
                .filter(|(t, cpu)| sample.time > *t && s.cpu_usec >= *cpu)
                .map(|(t, cpu)| host.cpu_percent((s.cpu_usec - cpu) as f64 / 1e6, sample.time - t));
            let mut memory = s.memory;
            let mut cores = 0.0;
            let mut containers = 0;
            for c in &sample.containers {
                if !owns_container(&r.dir, s.label.as_deref(), c) {
                    continue;
                }
                if let Some((cpu, mem)) = sample.stats.get(&c.id) {
                    cores += cpu;
                    memory += mem;
                    containers += 1;
                }
            }
            out.push(RunnerUsage {
                scope_label: r.scope.label(),
                name: r.name.clone(),
                cpu: own.map(|p| (p + host.cpu_percent(cores, 1.0)).min(100.0)),
                memory,
                memory_percent: host.memory_percent(memory),
                containers,
            });
        }
        out
    }
}

// ------------------------------------------------------------------------------------ Windows

/// Un processus Windows, réduit à ce dont la mesure a besoin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// Date de création : distingue deux processus qui ont porté le même numéro.
    pub created: i64,
    /// Temps CPU cumulé, en unités de 100 ns.
    pub cpu: u64,
    /// Mémoire privée, en octets (colonne « Mémoire » du Gestionnaire des tâches).
    pub memory: u64,
}

/// Suit l'arbre de processus d'un service et cumule son temps CPU.
///
/// Un processus suivi le reste jusqu'à sa fin, même si son parent se termine avant lui.
#[derive(Debug, Default)]
struct Tree {
    root: Option<(u32, i64)>,
    /// (numéro, création) → dernier temps CPU vu.
    members: HashMap<(u32, i64), u64>,
    cpu: u64,
    memory: u64,
}

impl Tree {
    fn update(&mut self, root_pid: u32, processes: &[Process]) {
        let root = processes
            .iter()
            .find(|p| p.pid == root_pid)
            .map(|p| (p.pid, p.created));
        let baseline = self.root != root || root.is_none();
        if baseline {
            *self = Self {
                root,
                ..Self::default()
            };
        }
        let mut children: HashMap<u32, Vec<&Process>> = HashMap::new();
        for p in processes {
            children.entry(p.parent).or_default().push(p);
        }
        let mut queue: VecDeque<&Process> = processes
            .iter()
            .filter(|p| {
                let id = (p.pid, p.created);
                Some(id) == root || self.members.contains_key(&id)
            })
            .collect();
        let mut seen: HashSet<u32> = queue.iter().map(|p| p.pid).collect();
        let mut members = HashMap::new();
        self.memory = 0;
        while let Some(p) = queue.pop_front() {
            let id = (p.pid, p.created);
            // Un nouveau venu a tout consommé depuis la mesure précédente, sauf à la première.
            let before = match self.members.get(&id) {
                Some(cpu) => *cpu,
                None if baseline => p.cpu,
                None => 0,
            };
            self.cpu += p.cpu.saturating_sub(before);
            self.memory += p.memory;
            members.insert(id, p.cpu);
            for c in children.get(&p.pid).into_iter().flatten() {
                // Un « enfant » plus vieux que son parent : numéro réutilisé, pas un vrai enfant.
                if c.created >= p.created && seen.insert(c.pid) {
                    queue.push_back(c);
                }
            }
        }
        self.members = members;
    }
}

/// Un service à la publication précédente.
struct Published {
    at: Instant,
    root: Option<(u32, i64)>,
    cpu: u64,
}

/// Mesure les runners Windows. `tick` est appelé souvent (chaque seconde) pour ne pas manquer les
/// processus brefs, `report` à chaque publication.
#[derive(Default)]
pub struct WinSampler {
    trees: HashMap<String, Tree>,
    published: HashMap<String, Published>,
}

impl WinSampler {
    pub fn reset(&mut self) {
        self.trees.clear();
        self.published.clear();
    }

    /// Relève l'arbre de chaque service démarré ; `roots` : service et numéro de son processus.
    pub fn tick(&mut self, roots: &[(String, u32)], processes: &[Process]) {
        self.trees
            .retain(|s, _| roots.iter().any(|(name, _)| name == s));
        for (service, pid) in roots {
            self.trees
                .entry(service.clone())
                .or_default()
                .update(*pid, processes);
        }
    }

    pub fn report(
        &mut self,
        runners: &[LocalRunner],
        host: &Host,
        now: Instant,
    ) -> Vec<RunnerUsage> {
        let prev = std::mem::take(&mut self.published);
        let mut out = Vec::new();
        for r in runners {
            let Some(tree) = self.trees.get(&r.service).filter(|t| t.root.is_some()) else {
                continue;
            };
            self.published.insert(
                r.service.clone(),
                Published {
                    at: now,
                    root: tree.root,
                    cpu: tree.cpu,
                },
            );
            let cpu = prev
                .get(&r.service)
                .filter(|p| now > p.at && p.root == tree.root && tree.cpu >= p.cpu)
                .map(|p| {
                    host.cpu_percent((tree.cpu - p.cpu) as f64 / 1e7, (now - p.at).as_secs_f64())
                });
            out.push(RunnerUsage {
                scope_label: r.scope.label(),
                name: r.name.clone(),
                cpu,
                memory: tree.memory,
                memory_percent: host.memory_percent(tree.memory),
                containers: 0,
            });
        }
        out
    }
}

/// Services démarrés parmi `services`, avec le numéro de leur processus. Sans élévation.
pub fn service_pids(services: &[String]) -> Vec<(String, u32)> {
    #[cfg(windows)]
    {
        services
            .iter()
            .filter_map(|s| Some((s.clone(), crate::winhelper::service_pid(s).ok()??)))
            .collect()
    }
    #[cfg(not(windows))]
    {
        let _ = services;
        vec![]
    }
}

#[cfg(not(windows))]
fn total_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kib * 1024)
}

#[cfg(windows)]
fn total_memory() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.ullTotalPhys)
}

#[cfg(not(windows))]
pub fn processes() -> Result<Vec<Process>> {
    Err(crate::Error::Invalid(
        "processus Windows indisponibles sur ce système".into(),
    ))
}

/// Tous les processus du PC, y compris ceux des autres comptes. Sans élévation.
#[cfg(windows)]
pub fn processes() -> Result<Vec<Process>> {
    use windows::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessInformation,
    };
    use windows::Win32::Foundation::STATUS_INFO_LENGTH_MISMATCH;

    /// Début de SYSTEM_PROCESS_INFORMATION. Le crate `windows` cache ces champs sous `Reserved1`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Entry {
        next: u32,
        _threads: u32,
        private_working_set: i64,
        _hard_faults: u32,
        _threads_peak: u32,
        _cycles: u64,
        created: i64,
        user: i64,
        kernel: i64,
        _name_len: [u16; 2],
        _name: *const u16,
        _priority: i32,
        pid: usize,
        parent: usize,
    }
    const ENTRY: usize = std::mem::size_of::<Entry>();

    let mut size = 1usize << 20;
    let buf = loop {
        // u64 : la structure demande un alignement de 8 octets.
        let mut buf = vec![0u64; size.div_ceil(8)];
        let bytes = buf.len() * 8;
        let mut needed = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                bytes as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH && size < (64 << 20) {
            // Marge : des processus peuvent apparaître entre les deux appels.
            size = (needed as usize + (64 << 10)).max(size * 2);
            continue;
        }
        status
            .ok()
            .map_err(|e| crate::Error::Helper(format!("liste des processus : {e}")))?;
        break buf;
    };
    let bytes = buf.len() * 8;
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + ENTRY <= bytes {
        // Lecture dans les limites du tampon, vérifiées juste au-dessus.
        let e: Entry = unsafe {
            buf.as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<Entry>()
                .read_unaligned()
        };
        // Le processus 0 (« inactif ») cumule le temps libre du PC : à ignorer.
        if e.pid != 0 {
            out.push(Process {
                pid: e.pid as u32,
                parent: e.parent as u32,
                created: e.created,
                cpu: (e.user + e.kernel).max(0) as u64,
                memory: e.private_working_set.max(0) as u64,
            });
        }
        if e.next == 0 {
            break;
        }
        offset += e.next as usize;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::mock::MockExec;
    use crate::github::Scope;
    use crate::inventory::RunnerKind;

    const GIB: u64 = 1 << 30;
    const HOST: Host = Host {
        cores: 4,
        memory: Some(16 * GIB),
    };

    fn runner(name: &str) -> LocalRunner {
        LocalRunner {
            name: name.into(),
            kind: RunnerKind::Wsl,
            scope: Scope::Repo {
                owner: "powange".into(),
                repo: "app".into(),
            },
            labels: vec![],
            dir: format!("/opt/actions-runners/{name}"),
            service: format!("actions.runner.powange-app.{name}.service"),
        }
    }

    #[test]
    fn tailles_docker() {
        assert_eq!(parse_size("1.5GiB "), Some(GIB * 3 / 2));
        assert_eq!(parse_size("512MiB"), Some(512 << 20));
        assert_eq!(parse_size("0B"), Some(0));
        assert_eq!(parse_size("--"), None);
    }

    #[tokio::test]
    async fn wsl_avec_conteneurs() {
        let n = std::sync::atomic::AtomicUsize::new(0);
        let m = MockExec::new(move |_| {
            // 10 s d'écart ; le runner 1 consomme 4 s de CPU, soit 10 % de 4 cœurs.
            let first = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let (time, cpu) = if first {
                ("100.0", "1000000")
            } else {
                ("110.0", "5000000")
            };
            MockExec::ok(&format!(
                "time {time}\n\
                 svc 0 {cpu} 1073741824 abc123\n\
                 svc 1 7000000 1048576 -\n\
                 ctr aaa\t\t/var/lib/x\tabc123=,maintainer=x\n\
                 ctr bbb\t/opt/actions-runners/pc-wsl-1/_work/app/app\t\tz=1\n\
                 ctr ccc\t\t/opt/actions-runners/pc-wsl-2/_work\t\n\
                 ctr ddd\t/home/pierre/site\t/opt/actions-runners/pc-wsl-10/_work\tabc1234=\n\
                 stat aaa\t100.00%\t1GiB / 15GiB\n\
                 stat bbb\t20.00%\t1GiB / 15GiB\n\
                 stat ccc\t0.00%\t1MiB / 15GiB\n\
                 stat ddd\t300.00%\t8GiB / 15GiB\n"
            ))
        });
        let runners = [runner("pc-wsl-1"), runner("pc-wsl-2"), runner("arrete")];
        let mut s = WslSampler::default();
        let u = s.sample(&m, "Ubuntu", &runners, &HOST).await.unwrap();
        assert_eq!(u.len(), 2, "un service arrêté n'a pas de chiffres");
        assert_eq!(u[0].cpu, None);
        let u = s.sample(&m, "Ubuntu", &runners, &HOST).await.unwrap();
        // 10 % (service) + 120 % d'un cœur, soit 30 % du PC.
        assert!((u[0].cpu.unwrap() - 40.0).abs() < 1e-6);
        assert_eq!((u[0].memory, u[0].containers), (3 * GIB, 2));
        assert!((u[0].memory_percent.unwrap() - 18.75).abs() < 1e-6);
        assert_eq!(u[1].cpu, Some(0.0));
        assert_eq!((u[1].memory, u[1].containers), (2 << 20, 1));
    }

    #[test]
    fn wsl_redemarre() {
        let runners = [runner("a")];
        let at = |time: f64, cpu: u64| {
            parse_sample(&format!("time {time}\nsvc 0 {cpu} 10 -\n")).unwrap()
        };
        let mut s = WslSampler::default();
        s.compute(&runners, &at(500.0, 9_000_000), &HOST);
        assert_eq!(s.compute(&runners, &at(5.0, 100), &HOST)[0].cpu, None);
        assert_eq!(s.compute(&runners, &at(15.0, 100), &HOST)[0].cpu, Some(0.0));
        assert!(parse_sample("erreur\n").is_none());
    }

    /// Exécute le vrai script avec de faux `/proc`, cgroups, `systemctl` et `docker`.
    #[cfg(target_os = "linux")]
    fn run_script(v2: bool) -> WslSample {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let write = |path: &str, text: &[u8]| {
            let p = root.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
        };
        write("proc/uptime", b"42.50 100.00\n");
        for (pid, comm, ticks) in [(10, "Runner.Listener", 100), (11, "Runner.Worker", 200)] {
            // Un nom avec espace et parenthèse ne doit pas décaler les champs.
            write(
                &format!("proc/{pid}/stat"),
                format!("{pid} (a) b) S 1 1 1 0 -1 0 0 0 0 0 {ticks} 0 50 0 20 0 1 0 5\n")
                    .as_bytes(),
            );
            write(
                &format!("proc/{pid}/status"),
                b"Name:\tx\nVmRSS:\t9000 kB\nRssAnon:\t1024 kB\n",
            );
            write(&format!("proc/{pid}/comm"), format!("{comm}\n").as_bytes());
        }
        let base = if v2 { "cg" } else { "cg/systemd" };
        // Le processus 999 vient de se terminer : sa disparition ne doit pas fausser le total.
        write(
            &format!("{base}/system.slice/a/cgroup.procs"),
            b"10\n999\n11\n",
        );
        if v2 {
            write(
                "cg/system.slice/a/cpu.stat",
                b"usage_usec 1234\nuser_usec 1\n",
            );
            write(
                "cg/system.slice/a/memory.stat",
                b"anon 1000\nfile 5000\nshmem 24\n",
            );
        }
        write("runner/.runner", b"\xEF\xBB\xBF{\"AgentName\": \"PC\"}");
        for (name, body) in [
            (
                "systemctl",
                "for a; do :; done; [ \"$a\" = up ] && echo /system.slice/a; exit 0",
            ),
            ("runuser", "shift 3; exec \"$@\""),
            (
                "docker",
                "if [ \"$1\" = ps ]; then printf 'ctr id1\\t\\t\\tx=1\\n'; else printf 'stat id1\\t50.00%%\\t2MiB / 1GiB\\n'; fi",
            ),
        ] {
            write(
                &format!("bin/{name}"),
                format!("#!/bin/bash\n{body}\n").as_bytes(),
            );
            std::fs::set_permissions(
                root.join("bin").join(name),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        let out = std::process::Command::new("bash")
            .args(["-c", SAMPLE_SCRIPT, "bash"])
            .args([root.join("cg"), root.join("proc")])
            .args(["down", "/x", "up"])
            .arg(root.join("runner"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    root.join("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
        parse_sample(&String::from_utf8(out.stdout).unwrap()).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn script_wsl() {
        use sha2::{Digest, Sha256};
        let label = hex::encode(Sha256::digest(b"{\"agentname\": \"pc\"}"))[..6].to_owned();
        let s = run_script(true);
        assert_eq!(s.time, 42.5);
        assert_eq!(s.services.len(), 1, "le service arrêté est absent");
        assert_eq!(
            s.services[&1],
            ServiceSample {
                cpu_usec: 1234,
                memory: 1024,
                label: Some(label.clone())
            }
        );
        assert_eq!(s.containers[0].id, "id1");
        assert_eq!(s.stats["id1"], (0.5, 2 << 20));

        // Ancienne hiérarchie : 100 + 200 + 2 × 50 tics, à 100 tics par seconde.
        let s = run_script(false);
        assert_eq!(
            s.services[&1],
            ServiceSample {
                cpu_usec: 4_000_000,
                memory: 2 << 20,
                label: Some(label)
            }
        );
    }

    fn p(pid: u32, parent: u32, created: i64, cpu: u64) -> Process {
        Process {
            pid,
            parent,
            created,
            cpu,
            memory: 100,
        }
    }

    #[test]
    fn arbre_windows() {
        let mut t = Tree::default();
        // 50 est plus vieux que le service 10 : son parent 10 était un autre processus.
        t.update(
            10,
            &[p(10, 1, 5, 500), p(11, 10, 6, 300), p(50, 10, 2, 900)],
        );
        assert_eq!((t.cpu, t.memory), (0, 200));
        // Un compilateur apparaît (12), avec son propre enfant (13).
        t.update(
            10,
            &[
                p(10, 1, 5, 510),
                p(11, 10, 6, 300),
                p(12, 11, 7, 40),
                p(13, 12, 8, 5),
            ],
        );
        assert_eq!((t.cpu, t.memory), (55, 400));
        // 12 se termine : 13 reste compté. 11 a été remplacé par un processus étranger.
        t.update(10, &[p(10, 1, 5, 510), p(11, 1, 9, 9999), p(13, 12, 8, 25)]);
        assert_eq!((t.cpu, t.memory), (75, 200));
        // Service redémarré sous un autre numéro : on repart de zéro.
        t.update(20, &[p(20, 1, 30, 70)]);
        assert_eq!((t.cpu, t.memory), (0, 100));
    }

    #[test]
    fn rapport_windows() {
        let r = LocalRunner {
            kind: RunnerKind::Windows,
            ..runner("pc-win-1")
        };
        let roots = [(r.service.clone(), 10)];
        let runners = [r];
        let start = Instant::now();
        let mut s = WinSampler::default();
        s.tick(&roots, &[p(10, 1, 5, 0)]);
        assert_eq!(s.report(&runners, &HOST, start)[0].cpu, None);
        // 2 s de CPU en 5 s sur 4 cœurs.
        s.tick(&roots, &[p(10, 1, 5, 20_000_000)]);
        let u = s.report(&runners, &HOST, start + Duration::from_secs(5));
        assert!((u[0].cpu.unwrap() - 10.0).abs() < 1e-6);
        s.tick(&[], &[]);
        assert!(s.report(&runners, &HOST, start).is_empty());
    }

    /// Mesure réelle : ce test consomme du CPU et de la mémoire, et doit se retrouver lui-même.
    #[cfg(windows)]
    #[test]
    fn processus_windows_reels() {
        let me = std::process::id();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/c", "ping -n 20 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let block = std::hint::black_box(vec![1u8; 64 << 20]);
        let find = || {
            let all = processes().unwrap();
            let p = *all.iter().find(|p| p.pid == me).unwrap();
            (all, p)
        };
        let (all, before) = find();
        let c = all.iter().find(|p| p.pid == child.id()).unwrap();
        assert_eq!(c.parent, me);
        assert!(c.created >= before.created && before.created > 0);
        assert!(before.memory > 60 << 20, "{before:?}");
        let start = Instant::now();
        let mut x = 0u64;
        while start.elapsed() < Duration::from_millis(500) {
            x = std::hint::black_box(x.wrapping_add(1));
        }
        let (_, after) = find();
        let used = after.cpu - before.cpu;
        assert!(used > 2_000_000, "200 ms au moins, vu {used}");
        let _ = child.kill();
        let _ = child.wait();
        drop(block);
        assert!(Host::current().memory.unwrap() > GIB);
    }
}
