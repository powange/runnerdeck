import { listen } from '@tauri-apps/api/event'
import type { Progress } from '~/types'

// État global : l'opération continue côté Rust même si on change de page,
// donc sa progression ne doit pas vivre dans un composant.
const steps = ref<Progress[]>([])
let listening: Promise<unknown> | null = null

function ensureListener() {
  listening ??= listen<Progress>('operation:progress', ({ payload }) => {
    const i = steps.value.findIndex(s => s.step === payload.step)
    if (i >= 0) steps.value[i] = payload
    else steps.value.push(payload)
  })
  return listening
}

/** Progression des opérations (ajout, suppression), partagée par toute l'appli. */
export function useProgress() {
  async function start() {
    steps.value = []
    await ensureListener()
  }
  // Conservé pour compatibilité : l'écoute reste active pour toute l'appli.
  function stop() {}
  return { steps, start, stop }
}
