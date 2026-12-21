<script setup lang="ts">
import type { RunnerView } from '~/types'
import { KIND_LABEL } from '~/types'

const props = defineProps<{ source: RunnerView | null, runners: RunnerView[] }>()
const emit = defineEmits<{ done: [] }>()
const open = defineModel<boolean>('open', { required: true })

const { call } = useBackend()
const toast = useToast()
const progress = useProgress()

// Étiquettes que GitHub ajoute tout seul à chaque runner : inutile de les recopier.
const AUTO_LABELS = ['self-hosted', 'linux', 'windows', 'x64']

const count = ref(1)
const names = ref<string[]>([])
const labels = ref<string[]>([])
const suggesting = ref(false)
const state = ref<'form' | 'running' | 'error'>('form')

let request = 0
async function suggest() {
  const s = props.source
  if (!s) return
  const id = ++request
  suggesting.value = true
  try {
    const list = await call<string[]>('suggest_names', { scope: s.scope, count: count.value, kind: s.kind, like: s.name })
    // Une demande plus récente a pu partir entre-temps.
    if (id === request) names.value = list
  }
  catch { /* erreur déjà affichée */ }
  finally { if (id === request) suggesting.value = false }
}

watch(open, (v) => {
  if (!v || !props.source) return
  state.value = 'form'
  names.value = []
  labels.value = props.source.labels.filter(l => !AUTO_LABELS.includes(l.toLowerCase()))
  if (count.value === 1) suggest()
  else count.value = 1 // le changement relance la proposition de noms
})
watch(count, suggest)

function nameError(i: number): string | undefined {
  const n = names.value[i] ?? ''
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(n)) return 'Lettres, chiffres, tirets, points et soulignés.'
  const same = (o: string) => o.toLowerCase() === n.toLowerCase()
  if (names.value.some((o, j) => j < i && same(o))) return 'Nom en double.'
  // Les runners WSL partagent un dossier : leur nom est unique tous dépôts confondus.
  const taken = props.runners.some(r => same(r.name)
    && (r.scope_label === props.source?.scope_label || (r.kind === 'wsl' && props.source?.kind === 'wsl')))
  return taken ? 'Ce nom est déjà pris.' : undefined
}
const valid = computed(() => !suggesting.value && names.value.length > 0 && names.value.every((_, i) => !nameError(i)))

async function confirm() {
  const s = props.source
  if (!s || !valid.value) return
  state.value = 'running'
  await progress.start()
  try {
    const added = await call<string[]>('runner_add', { request: { kind: s.kind, scope: s.scope, names: names.value, labels: labels.value } })
    toast.add({ title: added.length > 1 ? `${added.length} runners ajoutés` : `${added[0]} ajouté`, color: 'success' })
    open.value = false
  }
  catch { state.value = 'error' }
  finally { emit('done') }
}
</script>

<template>
  <UModal
    v-model:open="open"
    :title="`Dupliquer ${source?.name ?? ''}`"
    :description="source ? `${KIND_LABEL[source.kind]} · ${source.scope_label}` : ''"
    :dismissible="state !== 'running'"
    :close="state !== 'running'"
  >
    <template #body>
      <div v-if="state === 'form'" class="space-y-4">
        <UFormField label="Runners supplémentaires">
          <UInputNumber v-model="count" :min="1" :max="8" />
        </UFormField>
        <UFormField v-for="(_, i) in names" :key="i" :label="names.length > 1 ? `Nom ${i + 1}` : 'Nom'" :error="nameError(i)">
          <UInput v-model="names[i]" class="w-full" />
        </UFormField>
        <UFormField label="Étiquettes" help="Reprises du runner d'origine.">
          <UInputTags v-model="labels" placeholder="Ajouter une étiquette" class="w-full" />
        </UFormField>
        <p v-if="source?.kind === 'windows'" class="text-sm text-muted">
          Windows demandera une fois l'autorisation administrateur, pour créer les services.
        </p>
      </div>
      <div v-else class="space-y-4">
        <ProgressList :steps="progress.steps.value" />
        <UAlert
          v-if="state === 'error'"
          color="error"
          variant="subtle"
          title="L'installation a échoué"
          description="Ce qui avait été créé pour le runner en échec a été annulé. Le runner d'origine n'est pas touché."
        />
      </div>
    </template>
    <template #footer>
      <div class="flex w-full justify-end gap-2">
        <UButton :label="state === 'error' ? 'Fermer' : 'Annuler'" color="neutral" variant="ghost" :disabled="state === 'running'" @click="open = false" />
        <UButton v-if="state !== 'error'" label="Dupliquer" icon="i-lucide-copy-plus" :loading="state === 'running'" :disabled="!valid" @click="confirm" />
      </div>
    </template>
  </UModal>
</template>
