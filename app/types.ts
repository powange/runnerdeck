// Types partagés avec le cœur Rust (sérialisation serde).

export type Scope =
  | { kind: 'repo', owner: string, repo: string }
  | { kind: 'org', org: string }

export type Status = 'busy' | 'idle' | 'offline' | 'stopped' | 'unknown'
export type ViewKind = 'wsl' | 'windows' | 'remote'
export type System = 'windows' | 'linux' | 'wsl' | 'macos'

export interface RunnerView {
  name: string
  kind: ViewKind
  /** Null si GitHub ne le connaît pas. Un runner distant sous WSL y est vu comme « linux ». */
  system: System | null
  scope: Scope
  scope_label: string
  labels: string[]
  status: Status
  local: boolean
  github_id: number | null
  job: JobInfo | null
}

export interface JobInfo {
  workflow: string
  name: string
  branch: string | null
  url: string | null
  /** Début du job, ISO 8601 UTC. */
  started_at: string | null
}

/** CPU et mémoire d'un runner, en part de la machine entière. */
export interface RunnerUsage {
  scope_label: string
  name: string
  /** Null à la première mesure. */
  cpu: number | null
  /** Octets. */
  memory: number
  memory_percent: number | null
  /** Conteneurs Docker comptés dans ces chiffres. */
  containers: number
}

/** « 12 % », « < 1 % ». */
export function formatPercent(value: number): string {
  return value > 0 && value < 1 ? '< 1 %' : `${Math.round(value)} %`
}

/** « 850 Mo », « 3,2 Go » (unités de 1024, comme Windows). */
export function formatBytes(bytes: number): string {
  const mb = bytes / 1024 ** 2
  if (mb < 1000) return `${Math.round(mb)} Mo`
  return `${(mb / 1024).toLocaleString('fr-FR', { minimumFractionDigits: 1, maximumFractionDigits: 1 })} Go`
}

/** Serveur qui rassemble les mesures des autres machines (la clé reste côté Rust). */
export interface ServerSettings {
  url: string
  has_key: boolean
}

export interface ServerState {
  version: string
  machines: { machine: string, system: 'linux' | 'wsl', version: string, paused?: boolean, age_secs: number, runners: RunnerUsage[] }[]
}

export interface RunnersUpdate {
  runners: RunnerView[]
  guard: GuardState
  /** Millisecondes depuis 1970. */
  updated_at: number
  token_expires: string | null
  token_days_left: number | null
}

export interface Account {
  login: string
  expires: string | null
  days_left: number | null
}

/** Durée lisible depuis une date ISO : « 45 s », « 12 min 03 s », « 1 h 05 min ». */
export function elapsedSince(iso: string | null, now: number): string {
  if (!iso) return ''
  const start = Date.parse(iso)
  if (Number.isNaN(start)) return ''
  const s = Math.max(0, Math.floor((now - start) / 1000))
  const pad = (n: number) => String(n).padStart(2, '0')
  if (s < 60) return `${s} s`
  if (s < 3600) return `${Math.floor(s / 60)} min ${pad(s % 60)} s`
  return `${Math.floor(s / 3600)} h ${pad(Math.floor((s % 3600) / 60))} min`
}

/** Avertissement d'expiration du jeton, ou null s'il reste plus de 7 jours. */
export function tokenWarning(days: number | null): string | null {
  if (days === null) return null
  if (days < 0) return 'Ton jeton GitHub a expiré : l\'appli ne peut plus lire ni gérer tes runners. Les runners déjà installés continuent de tourner.'
  if (days === 0) return 'Ton jeton GitHub expire aujourd\'hui.'
  if (days <= 7) return `Ton jeton GitHub expire dans ${days} jour${days > 1 ? 's' : ''}.`
  return null
}

export interface RepoInfo {
  owner: string
  name: string
  full_name: string
  private: boolean
}

export interface Prereqs {
  systemd: boolean
  docker_installed: boolean
  docker: boolean
  runner_user: boolean
  runner_in_docker_group: boolean
  docker_usable: boolean
}

export type RunnerKind = 'wsl' | 'windows'

export type Tool = 'node' | 'rust' | 'build_tools'

export interface WinPrereqs {
  supported: boolean
  account: boolean
  tools: { node: boolean, rust: boolean, build_tools: boolean }
}

export type DockerMode = 'engine' | 'desktop'

export interface GuardState {
  docker_ok: boolean | null
  paused: string[]
  failures: number
}

export interface Settings {
  wsl_distro: string | null
  docker_mode: DockerMode
  refresh_seconds: number
  default_labels: string[]
  wsl_name_prefix: string
  win_name_prefix: string
  win_default_labels: string[]
  watched_scopes: Scope[]
  start_with_windows: boolean
  weekly_cleanup: boolean
  /** Lecture seule : secondes depuis 1970. */
  last_cleanup: number | null
}

export interface Progress {
  step: string
  label: string
  state: 'running' | 'done' | 'failed'
  detail: string | null
}

export const STATUS_LABEL: Record<Status, string> = {
  busy: 'Occupé',
  idle: 'Libre',
  offline: 'Hors ligne',
  stopped: 'Arrêté',
  unknown: 'Inconnu',
}

export const STATUS_COLOR: Record<Status, 'warning' | 'success' | 'error' | 'neutral' | 'info'> = {
  busy: 'warning',
  idle: 'success',
  offline: 'error',
  stopped: 'neutral',
  unknown: 'info',
}

export const KIND_LABEL: Record<ViewKind, string> = {
  wsl: 'Linux WSL',
  windows: 'Windows',
  remote: 'Distant',
}

export const SYSTEM_LABEL: Record<System, string> = {
  windows: 'Windows',
  linux: 'Linux',
  wsl: 'Linux WSL',
  macos: 'macOS',
}
