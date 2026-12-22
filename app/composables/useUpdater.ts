import { check, type Update } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { getVersion } from '@tauri-apps/api/app'
import { invoke } from '@tauri-apps/api/core'
import type { RunnerView, RunnersUpdate } from '~/types'

const ONE_HOUR = 60 * 60 * 1000
const IDLE_POLL = 30 * 1000
const AUTO_KEY = 'runnerdeck-auto-update'

// État partagé par toute l'appli (bandeau + réglages).
const current = ref<string>('')
// shallowRef + markRaw : l'objet Update utilise des champs privés (#rid) ; un proxy réactif de Vue
// les rend inaccessibles (« Cannot read private member… »).
const available = shallowRef<Update | null>(null)
const checking = ref(false)
const installing = ref(false)
const downloaded = ref(0)
const total = ref<number | null>(null)
const lastError = ref<string | null>(null)
const errorKind = ref<'check' | 'install' | null>(null)
/** Mise à jour automatique (réglage gardé dans le navigateur intégré, activée par défaut). */
const auto = ref(localStorage.getItem(AUTO_KEY) !== 'false')
/** Mise à jour téléchargée, en attente qu'aucun runner local ne soit occupé. */
const waitingBusy = ref<number | null>(null)
/** Attente choisie à la main dans la pop-up : vaut même si la mise à jour automatique est coupée. */
const waitRequested = ref(false)
/** Recherche des runners occupés, entre le clic sur « Installer » et la pop-up. */
const preparing = ref(false)
/** Pop-up « attendre ou installer de suite ». */
const choiceOpen = ref(false)
/** Runners de ce PC occupés au moment du clic ; null si leur état n'a pas pu être lu. */
const choiceBusy = ref<RunnerView[] | null>([])
let started = false
let running = false
/** Installer sans attendre la fin des jobs. */
let force = false
/** Interrompt la pause entre deux vérifications des runners. */
let wake: (() => void) | undefined

watch(auto, (v) => {
  localStorage.setItem(AUTO_KEY, String(v))
  wake?.()
  if (v) runUpdate()
})

async function checkNow() {
  if (installing.value) return
  checking.value = true
  lastError.value = null
  errorKind.value = null
  try {
    const update = await check()
    // Même version déjà en cours de téléchargement ou en attente : on garde l'objet utilisé.
    if (running && update && update.version === available.value?.version) return
    available.value = update ? markRaw(update) : null
  }
  catch (e) {
    lastError.value = String(e)
    errorKind.value = 'check'
  }
  finally {
    checking.value = false
  }
}

function onProgress(event: { event: string, data?: { contentLength?: number, chunkLength?: number } }) {
  if (event.event === 'Started') total.value = event.data?.contentLength ?? null
  else if (event.event === 'Progress') downloaded.value += event.data?.chunkLength ?? 0
}

/** Runners créés par l'appli (WSL ou Windows) qui exécutent un job. */
async function localBusy(): Promise<RunnerView[]> {
  // Actualisation forcée : l'état publié par la boucle de fond peut dater de 30 s.
  const { runners: list } = await invoke<RunnersUpdate>('runners_list', { force: true })
  return list.filter(r => r.local && r.status === 'busy')
}

const pause = (ms: number) => new Promise<void>((resolve) => {
  const timer = setTimeout(resolve, ms)
  wake = () => {
    clearTimeout(timer)
    resolve()
  }
})

/** Faut-il encore installer : mise à jour automatique, attente choisie, ou installation de suite. */
const wanted = () => auto.value || waitRequested.value || force

/**
 * Seul chemin d'installation : téléchargement (signature vérifiée par le plugin), puis attente
 * qu'aucun runner local ne soit occupé (sauf `force`), puis installation et redémarrage de l'appli.
 */
async function runUpdate() {
  if (running || !wanted() || !available.value) return
  running = true
  lastError.value = null
  errorKind.value = null
  try {
    let update: Update | null = null
    for (;;) {
      if (!wanted() || !available.value) return
      if (available.value !== update) {
        // Premier tour, ou version plus récente trouvée pendant l'attente.
        update = available.value
        downloaded.value = 0
        total.value = null
        await update.download(onProgress)
        continue
      }
      if (force) break
      let busy: number
      try { busy = (await localBusy()).length }
      catch { busy = -1 } // état inconnu : on attend, par prudence
      // Le choix a pu changer pendant la lecture.
      if (!wanted() || available.value !== update) continue
      if (busy === 0 || force) break
      waitingBusy.value = busy
      await pause(IDLE_POLL)
    }
    waitingBusy.value = null
    installing.value = true
    await update.install()
    await relaunch()
  }
  catch (e) {
    lastError.value = String(e)
    errorKind.value = 'install'
  }
  finally {
    installing.value = false
    waitingBusy.value = null
    waitRequested.value = false
    choiceOpen.value = false
    force = false
    running = false
  }
}

/**
 * Installation demandée à la main : immédiate si aucun runner de ce PC n'est occupé, sinon une
 * pop-up propose d'attendre la fin des jobs.
 */
async function requestInstall() {
  if (!available.value || installing.value || preparing.value) return
  preparing.value = true
  try { choiceBusy.value = await localBusy() }
  catch { choiceBusy.value = null }
  finally { preparing.value = false }
  if (!available.value || installing.value) return
  if (choiceBusy.value?.length === 0) installNow()
  else choiceOpen.value = true
}

/** Installe de suite, même si des runners sont occupés. */
function installNow() {
  choiceOpen.value = false
  if (!available.value || installing.value) return
  force = true
  installing.value = true
  wake?.()
  runUpdate()
}

/** Installe dès qu'aucun runner de ce PC n'exécute de job. */
function installWhenIdle() {
  choiceOpen.value = false
  if (!available.value || installing.value) return
  waitRequested.value = true
  waitingBusy.value ??= choiceBusy.value?.length ?? -1
  runUpdate()
}

function cancelWait() {
  waitRequested.value = false
  if (!auto.value) waitingBusy.value = null
  wake?.()
}

async function checkAndMaybeInstall() {
  await checkNow()
  if (available.value && auto.value) await runUpdate()
}

export function useUpdater() {
  if (!started) {
    started = true
    getVersion().then(v => (current.value = v)).catch(() => {})
    // Première vérification peu après le démarrage, puis toutes les heures.
    setTimeout(checkAndMaybeInstall, 5000)
    setInterval(checkAndMaybeInstall, ONE_HOUR)
  }
  const percent = computed(() => (total.value ? Math.round((downloaded.value / total.value) * 100) : null))
  /** Attente en cours : texte commun au bandeau et aux réglages. */
  const waitingText = computed(() => {
    const n = waitingBusy.value
    if (n === null) return null
    return `installation automatique dès qu'aucun runner de ce PC n'exécute de job${n > 0 ? ` (${n} occupé${n > 1 ? 's' : ''})` : ''}`
  })
  return {
    current, available, checking, installing, percent, lastError, errorKind, auto, waitingBusy, waitingText,
    waitRequested, preparing, choiceOpen, choiceBusy, checkNow, requestInstall, installNow, installWhenIdle, cancelWait,
  }
}
