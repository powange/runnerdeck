// Types partagés avec le cœur Rust (sérialisation serde).

export type Scope =
  | { kind: 'repo', owner: string, repo: string }
  | { kind: 'org', org: string }

export type Status = 'busy' | 'idle' | 'offline' | 'stopped' | 'unknown'
export type ViewKind = 'wsl' | 'windows' | 'remote'

export interface RunnerView {
  name: string
  kind: ViewKind
  scope: Scope
  scope_label: string
  labels: string[]
  status: Status
  local: boolean
  github_id: number | null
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
