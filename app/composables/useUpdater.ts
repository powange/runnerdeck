import { check, type Update } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { getVersion } from '@tauri-apps/api/app'
import { invoke } from '@tauri-apps/api/core'
import type { RunnersUpdate } from '~/types'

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
let started = false
let autoRunning = false

watch(auto, (v) => {
  localStorage.setItem(AUTO_KEY, String(v))
  if (v) autoUpdate()
})

async function checkNow() {
  checking.value = true
  lastError.value = null
  errorKind.value = null
  try {
    const update = await check()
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

/** Nombre de runners créés par l'appli (WSL ou Windows) qui exécutent un job. */
async function localBusy(): Promise<number> {
  // Actualisation forcée : l'état publié par la boucle de fond peut dater de 30 s.
  const { runners: list } = await invoke<RunnersUpdate>('runners_list', { force: true })
  return list.filter(r => r.kind !== 'remote' && r.status === 'busy').length
}

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

/**
 * Mise à jour automatique : téléchargement (signature vérifiée par le plugin), puis attente
 * qu'aucun runner local ne soit occupé, puis installation et redémarrage de l'appli.
 */
async function autoUpdate() {
  if (autoRunning || !auto.value || installing.value) return
  const update = available.value
  if (!update) return
  autoRunning = true
  try {
    downloaded.value = 0
    total.value = null
    await update.download(onProgress)
    for (;;) {
      if (!auto.value || available.value !== update) return
      let busy: number
      try { busy = await localBusy() }
      catch { busy = -1 } // état inconnu : on attend, par prudence
      if (busy === 0) break
      waitingBusy.value = busy
      await sleep(IDLE_POLL)
    }
    waitingBusy.value = null
    installing.value = true
    await update.install()
    await relaunch()
  }
  catch (e) {
    lastError.value = String(e)
    errorKind.value = 'install'
    installing.value = false
  }
  finally {
    waitingBusy.value = null
    autoRunning = false
  }
}

/**
 * Installation demandée à la main : immédiate, même si des runners sont occupés.
 */
async function installNow() {
  const update = available.value
  if (!update) return
  lastError.value = null
  errorKind.value = null
  installing.value = true
  downloaded.value = 0
  total.value = null
  try {
    await update.downloadAndInstall(onProgress)
    await relaunch()
  }
  catch (e) {
    lastError.value = String(e)
    errorKind.value = 'install'
    installing.value = false
  }
}

async function checkAndMaybeInstall() {
  await checkNow()
  if (available.value && auto.value) await autoUpdate()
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
  return { current, available, checking, installing, percent, lastError, errorKind, auto, waitingBusy, checkNow, installNow }
}
