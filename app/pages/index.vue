<script setup lang="ts">
import { h, resolveComponent } from 'vue'
import type { TableColumn, DropdownMenuItem } from '@nuxt/ui'
import type { GuardState, RunnerView, Settings } from '~/types'
import { KIND_LABEL, STATUS_COLOR, STATUS_LABEL } from '~/types'

const UBadge = resolveComponent('UBadge')
const UButton = resolveComponent('UButton')
const UDropdownMenu = resolveComponent('UDropdownMenu')

const { call } = useBackend()
const toast = useToast()
const progress = useProgress()

const runners = ref<RunnerView[]>([])
const loading = ref(false)
const connected = ref<boolean | null>(null)
const lastUpdate = ref<Date | null>(null)
const installing = useState('wizard-installing', () => false)
const guard = ref<GuardState>({ docker_ok: null, paused: [] })

async function refresh() {
  loading.value = true
  try {
    runners.value = await call<RunnerView[]>('runners_list', undefined, { silent: true })
    guard.value = await call<GuardState>('docker_guard_status', undefined, { silent: true })
    lastUpdate.value = new Date()
  }
  catch { /* l'état reste affiché ; l'erreur est dans le journal */ }
  finally {
    loading.value = false
  }
}

let timer: ReturnType<typeof setInterval> | undefined
onMounted(async () => {
  connected.value = !!(await call<{ login: string } | null>('auth_status', undefined, { silent: true }).catch(() => null))
  const settings = await call<Settings>('settings_get')
  await refresh()
  timer = setInterval(refresh, Math.max(5, settings.refresh_seconds) * 1000)
})
onBeforeUnmount(() => clearInterval(timer))

const busy = computed(() => runners.value.filter(r => r.local && r.status === 'busy').length)
const idle = computed(() => runners.value.filter(r => r.local && r.status === 'idle').length)
const stopped = computed(() => runners.value.filter(r => r.local && r.status === 'stopped').length)

async function service(r: RunnerView, action: 'start' | 'stop') {
  if (action === 'stop' && r.status === 'busy') {
    toast.add({ title: `${r.name} exécute un job`, description: 'Le job en cours échouera.', color: 'warning' })
  }
  await call('runner_service', { scope: r.scope, name: r.name, action })
  await refresh()
}

async function all(action: 'start' | 'stop') {
  await call('runners_service_all', { action })
  await refresh()
}

// Journal
const logsOpen = ref(false)
const logsRunner = ref<RunnerView | null>(null)
const logsText = ref('')
async function openLogs(r: RunnerView) {
  logsRunner.value = r
  logsText.value = 'Chargement…'
  logsOpen.value = true
  logsText.value = await call<string>('runner_logs', { scope: r.scope, name: r.name, lines: 200 }).catch(e => String(e))
}

// Suppression
const removeOpen = ref(false)
const removeTarget = ref<RunnerView | null>(null)
const removing = ref(false)
function askRemove(r: RunnerView) {
  removeTarget.value = r
  progress.steps.value = []
  removeOpen.value = true
}
async function confirmRemove() {
  const r = removeTarget.value
  if (!r) return
  removing.value = true
  await progress.start()
  try {
    await call('runner_remove', { scope: r.scope, name: r.name })
    toast.add({ title: `${r.name} supprimé`, color: 'success' })
    removeOpen.value = false
  }
  catch { /* détail affiché dans la liste d'étapes */ }
  finally {
    progress.stop()
    removing.value = false
    await refresh()
  }
}

function rowActions(r: RunnerView): DropdownMenuItem[][] {
  return [
    [
      { label: 'Démarrer', icon: 'i-lucide-play', disabled: r.status !== 'stopped', onSelect: () => service(r, 'start') },
      { label: 'Arrêter', icon: 'i-lucide-square', disabled: r.status === 'stopped', onSelect: () => service(r, 'stop') },
      { label: 'Journal', icon: 'i-lucide-scroll-text', onSelect: () => openLogs(r) },
    ],
    [{ label: 'Supprimer…', icon: 'i-lucide-trash-2', color: 'error', onSelect: () => askRemove(r) }],
  ]
}

const columns: TableColumn<RunnerView>[] = [
  { accessorKey: 'name', header: 'Nom' },
  { accessorKey: 'kind', header: 'Type', cell: ({ row }) => KIND_LABEL[row.original.kind] },
  { accessorKey: 'scope_label', header: 'Dépôt' },
  {
    accessorKey: 'labels',
    header: 'Étiquettes',
    cell: ({ row }) => h('div', { class: 'flex flex-wrap gap-1' },
      row.original.labels.map(l => h(UBadge, { color: 'neutral', variant: 'subtle', size: 'sm' }, () => l))),
  },
  {
    accessorKey: 'status',
    header: 'État',
    cell: ({ row }) => h(UBadge, { color: STATUS_COLOR[row.original.status], variant: 'subtle' }, () => STATUS_LABEL[row.original.status]),
  },
  {
    id: 'actions',
    header: '',
    cell: ({ row }) => row.original.local
      ? h('div', { class: 'text-right' }, h(UDropdownMenu, { items: rowActions(row.original), content: { align: 'end' } },
          () => h(UButton, { icon: 'i-lucide-ellipsis-vertical', color: 'neutral', variant: 'ghost', 'aria-label': 'Actions' })))
      : null,
  },
]
</script>

<template>
  <UDashboardPanel id="runners">
    <template #header>
      <UDashboardNavbar title="Runners">
        <template #right>
          <span v-if="lastUpdate" class="text-xs text-muted">Actualisé à {{ lastUpdate.toLocaleTimeString('fr-FR') }}</span>
          <UButton icon="i-lucide-refresh-cw" color="neutral" variant="ghost" :loading="loading" aria-label="Actualiser" @click="refresh" />
        </template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <template #left>
          <span class="text-sm">{{ busy }} occupés · {{ idle }} libres · {{ stopped }} arrêtés</span>
        </template>
        <template #right>
          <UButton icon="i-lucide-play" label="Tout démarrer" color="neutral" variant="outline" @click="all('start')" />
          <UButton icon="i-lucide-square" label="Tout arrêter" color="neutral" variant="outline" @click="all('stop')" />
          <UButton icon="i-lucide-plus" label="Ajouter un runner" to="/ajouter" />
        </template>
      </UDashboardToolbar>
    </template>

    <template #body>
      <UAlert
        v-if="connected === false"
        title="Pas encore connecté à GitHub"
        description="Enregistre un jeton fine-grained dans les réglages pour voir et gérer tes runners."
        color="warning"
        variant="subtle"
        icon="i-lucide-key-round"
        :actions="[{ label: 'Ouvrir les réglages', to: '/reglages' }]"
        class="mb-4"
      />
      <UAlert
        v-if="installing"
        title="Installation de runners en cours"
        color="info"
        variant="subtle"
        icon="i-lucide-loader-circle"
        :actions="[{ label: 'Voir la progression', to: '/ajouter' }]"
        class="mb-4"
      />
      <UAlert
        v-if="guard.docker_ok === false"
        title="Docker Desktop ne répond pas"
        :description="guard.paused.length
          ? `${guard.paused.length} runner(s) mis en pause pour ne pas accepter de jobs voués à l'échec. Ils redémarreront dès que Docker Desktop répondra.`
          : 'Lance Docker Desktop : sans lui, les jobs en conteneurs échouent.'"
        color="error"
        variant="subtle"
        icon="i-lucide-container"
        class="mb-4"
      />
      <UTable :data="runners" :columns="columns" :loading="loading && !runners.length" empty="Aucun runner. Ajoute-en un pour commencer." />
    </template>
  </UDashboardPanel>

  <USlideover v-model:open="logsOpen" :title="`Journal : ${logsRunner?.name ?? ''}`" :ui="{ content: 'max-w-3xl' }">
    <template #body>
      <pre class="text-xs whitespace-pre-wrap font-mono">{{ logsText }}</pre>
    </template>
  </USlideover>

  <UModal v-model:open="removeOpen" :title="`Supprimer ${removeTarget?.name ?? ''} ?`" :dismissible="!removing">
    <template #body>
      <p v-if="!progress.steps.value.length" class="text-sm">
        Le runner sera désenregistré de GitHub, son service supprimé et ses fichiers effacés.
        <strong v-if="removeTarget?.status === 'busy'">Il exécute un job en ce moment : ce job échouera.</strong>
      </p>
      <ProgressList v-else :steps="progress.steps.value" />
    </template>
    <template #footer>
      <div class="flex w-full justify-end gap-2">
        <UButton label="Annuler" color="neutral" variant="ghost" :disabled="removing" @click="removeOpen = false" />
        <UButton label="Supprimer" color="error" :loading="removing" @click="confirmRemove" />
      </div>
    </template>
  </UModal>
</template>
