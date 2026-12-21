import { listen } from '@tauri-apps/api/event'
import type { Progress } from '~/types'

/** Collecte les événements de progression d'une opération (ajout, suppression). */
export function useProgress() {
  const steps = ref<Progress[]>([])
  let unlisten: (() => void) | null = null

  async function start() {
    steps.value = []
    unlisten?.()
    unlisten = await listen<Progress>('operation:progress', ({ payload }) => {
      const i = steps.value.findIndex(s => s.step === payload.step)
      if (i >= 0) steps.value[i] = payload
      else steps.value.push(payload)
    })
  }

  function stop() {
    unlisten?.()
    unlisten = null
  }

  onBeforeUnmount(stop)
  return { steps, start, stop }
}
