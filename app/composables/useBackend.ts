import { invoke } from '@tauri-apps/api/core'

/** Appelle une commande Rust ; en cas d'erreur, affiche un toast et relance l'erreur. */
export function useBackend() {
  const toast = useToast()

  async function call<T>(command: string, args?: Record<string, unknown>, opts: { silent?: boolean } = {}): Promise<T> {
    try {
      return await invoke<T>(command, args)
    }
    catch (e: unknown) {
      const message = typeof e === 'object' && e && 'message' in e ? String((e as { message: unknown }).message) : String(e)
      if (!opts.silent) {
        toast.add({ title: 'Erreur', description: message, color: 'error', icon: 'i-lucide-circle-alert' })
      }
      throw new Error(message)
    }
  }

  return { call }
}
