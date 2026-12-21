import { check, type Update } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { getVersion } from '@tauri-apps/api/app'

const SIX_HOURS = 6 * 60 * 60 * 1000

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
let started = false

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

/**
 * Télécharge, vérifie la signature (faite par le plugin) et installe, puis redémarre l'appli.
 * Les runners ne sont pas touchés : ce sont des services indépendants de l'appli.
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
    await update.downloadAndInstall((event) => {
      if (event.event === 'Started') total.value = event.data.contentLength ?? null
      else if (event.event === 'Progress') downloaded.value += event.data.chunkLength
    })
    await relaunch()
  }
  catch (e) {
    lastError.value = String(e)
    errorKind.value = 'install'
    installing.value = false
  }
}

export function useUpdater() {
  if (!started) {
    started = true
    getVersion().then(v => (current.value = v)).catch(() => {})
    // Première vérification peu après le démarrage, puis toutes les 6 heures.
    setTimeout(checkNow, 5000)
    setInterval(checkNow, SIX_HOURS)
  }
  const percent = computed(() => (total.value ? Math.round((downloaded.value / total.value) * 100) : null))
  return { current, available, checking, installing, percent, lastError, errorKind, checkNow, installNow }
}
