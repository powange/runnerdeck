<script setup lang="ts">
import { h, resolveComponent } from 'vue'
import type { TableColumn, DropdownMenuItem } from '@nuxt/ui'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { openUrl } from '@tauri-apps/plugin-opener'
import type { GuardState, JobInfo, RunnerUsage, RunnerView, RunnersUpdate } from '~/types'
import { STATUS_COLOR, STATUS_LABEL, elapsedSince, formatBytes, formatPercent, tokenWarning } from '~/types'

const RunnerType = resolveComponent('RunnerType')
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
const guard = ref<GuardState>({ docker_ok: null, paused: [], failures: 0 })
const tokenDaysLeft = ref<number | null>(null)
const tokenAlert = computed(() => tokenWarning(tokenDaysLeft.value))

const rowId = (r: { scope_label: string, name: string }) => `${r.scope_label}/${r.name}`

// `numeric` : pc-wsl-2 passe avant pc-wsl-10.
const byText = new Intl.Collator('fr', { numeric: true, sensitivity: 'base' }).compare
/** Runners de ce PC d'abord, puis par nom (et par dépôt à nom égal). */
const compareRunners = (a: RunnerView, b: RunnerView) =>
  Number(b.local) - Number(a.local) || byText(a.name, b.name) || byText(a.scope_label, b.scope_label)

// Depuis quand chaque runner occupé attend que GitHub liste son job (clé : rowId).
const waitingSince = new Map<string, number>()
/** GitHub met parfois une trentaine de secondes à lister un job qui démarre. */
const JOB_WAIT_MS = 2 * 60 * 1000

function apply(u: RunnersUpdate) {
  const waiting = new Set<string>()
  for (const r of u.runners) {
    if (r.status === 'busy' && !r.job) {
      const id = rowId(r)
      waiting.add(id)
      if (!waitingSince.has(id)) waitingSince.set(id, Date.now())
    }
  }
  for (const id of [...waitingSince.keys()]) {
    if (!waiting.has(id)) waitingSince.delete(id)
  }
  runners.value = [...u.runners].sort(compareRunners)
  guard.value = u.guard
  tokenDaysLeft.value = u.token_days_left
  lastUpdate.value = new Date(u.updated_at)
}

/** Sans `force`, lit le dernier état publié par la boucle de fond (aucun appel à WSL). */
async function refresh(force = true) {
  loading.value = true
  try {
    apply(await call<RunnersUpdate>('runners_list', { force }, { silent: true }))
  }
  catch { /* l'état reste affiché ; l'erreur est dans le journal */ }
  finally {
    loading.value = false
  }
}

// CPU et mémoire : mesurés à part, toutes les 5 secondes environ (clé : rowId).
const usage = useState<Record<string, RunnerUsage & { at: number }>>('runners-usage', () => ({}))
/** Au-delà, la mesure n'arrive plus (WSL ou serveur muet, fenêtre restée cachée) : on ne montre rien. */
const USAGE_MAX_AGE_MS = 25_000
function applyUsage(list: RunnerUsage[]) {
  const at = Date.now()
  usage.value = { ...usage.value, ...Object.fromEntries(list.map(u => [rowId(u), { ...u, at }])) }
}
function usageOf(r: RunnerView) {
  const u = usage.value[rowId(r)]
  return r.status !== 'stopped' && u && now.value - u.at < USAGE_MAX_AGE_MS ? u : null
}
function usageCell(r: RunnerView, text: (u: RunnerUsage) => string) {
  const u = usageOf(r)
  if (!u) {
    const title = !r.local ? 'Pas de mesure reçue. Pour une autre machine : RunnerDeck ou l\'agent doit y tourner, relié au même serveur (Réglages).' : undefined
    return h('span', { class: 'text-dimmed', title }, '–')
  }
  const whole = r.local ? 'Part du PC entier' : 'Part de sa machine entière'
  const title = u.containers
    ? `${whole}, ${u.containers} conteneur${u.containers > 1 ? 's' : ''} Docker compris`
    : whole
  return h('span', { class: 'tabular-nums whitespace-nowrap', title }, text(u))
}

// Horloge pour la durée des jobs en cours.
const now = ref(Date.now())
let clock: ReturnType<typeof setInterval> | undefined
let unlisten: UnlistenFn | undefined
let unlistenUsage: UnlistenFn | undefined
onMounted(async () => {
  clock = setInterval(() => { now.value = Date.now() }, 1000)
  // L'actualisation est faite par la boucle de fond de l'appli : on écoute ses résultats.
  unlisten = await listen<RunnersUpdate>('runners:updated', e => apply(e.payload))
  unlistenUsage = await listen<RunnerUsage[]>('runners:usage', e => applyUsage(e.payload))
  connected.value = !!(await call<{ login: string } | null>('auth_status', undefined, { silent: true }).catch(() => null))
  await refresh(false)
})
onBeforeUnmount(() => {
  clearInterval(clock)
  unlisten?.()
  unlistenUsage?.()
})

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

// Duplication
const duplicateOpen = ref(false)
const duplicateSource = ref<RunnerView | null>(null)
function askDuplicate(r: RunnerView) {
  duplicateSource.value = r
  duplicateOpen.value = true
}

function rowActions(r: RunnerView): DropdownMenuItem[][] {
  return [
    [
      { label: 'Démarrer', icon: 'i-lucide-play', disabled: r.status !== 'stopped', onSelect: () => service(r, 'start') },
      { label: 'Arrêter', icon: 'i-lucide-square', disabled: r.status === 'stopped', onSelect: () => service(r, 'stop') },
      { label: 'Journal', icon: 'i-lucide-scroll-text', onSelect: () => openLogs(r) },
    ],
    [{ label: 'Dupliquer…', icon: 'i-lucide-copy-plus', disabled: installing.value, onSelect: () => askDuplicate(r) }],
    [{ label: 'Supprimer…', icon: 'i-lucide-trash-2', color: 'error', onSelect: () => askRemove(r) }],
  ]
}

function jobTitle(job: JobInfo) {
  return job.workflow ? `${job.workflow} › ${job.name}` : job.name
}

// Ligne sous chaque runner occupé : job en cours et durée.
const expanded = computed<Record<string, boolean>>(() =>
  Object.fromEntries(runners.value.filter(r => r.status === 'busy').map(r => [rowId(r), true])))

const columns: TableColumn<RunnerView>[] = [
  { accessorKey: 'name', header: 'Nom' },
  { accessorKey: 'kind', header: 'Type', cell: ({ row }) => h(RunnerType, { runner: row.original }) },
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
    id: 'cpu',
    header: 'CPU',
    cell: ({ row }) => usageCell(row.original, u => u.cpu === null ? '…' : formatPercent(u.cpu)),
  },
  {
    id: 'memory',
    header: 'Mémoire',
    cell: ({ row }) => usageCell(row.original, u =>
      formatBytes(u.memory) + (u.memory_percent === null ? '' : ` (${formatPercent(u.memory_percent)})`)),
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
          <UButton icon="i-lucide-refresh-cw" color="neutral" variant="ghost" :loading="loading" aria-label="Actualiser" @click="refresh()" />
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
        v-if="tokenAlert"
        :title="tokenAlert"
        description="Crée un nouveau jeton fine-grained avec les mêmes droits et enregistre-le dans les réglages."
        :color="(tokenDaysLeft ?? 0) < 0 ? 'error' : 'warning'"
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
      <UTable
        :data="runners"
        :columns="columns"
        :get-row-id="rowId"
        :expanded="expanded"
        :loading="loading && !runners.length"
        :ui="{ tr: 'data-[expanded=true]:border-b-0' }"
        empty="Aucun runner. Ajoute-en un pour commencer."
      >
        <template #expanded="{ row }">
          <div class="flex items-center gap-2 pl-4 -mt-2 text-sm min-w-0">
            <UIcon name="i-lucide-corner-down-right" class="size-4 shrink-0 text-muted" />
            <template v-if="row.original.job">
              <a
                v-if="row.original.job.url"
                class="truncate text-primary hover:underline cursor-pointer"
                title="Ouvrir le job sur GitHub"
                @click="openUrl(row.original.job.url)"
              >{{ jobTitle(row.original.job) }}</a>
              <span v-else class="truncate">{{ jobTitle(row.original.job) }}</span>
              <span v-if="row.original.job.branch" class="text-muted shrink-0">· {{ row.original.job.branch }}</span>
              <UBadge v-if="row.original.job.started_at" color="warning" variant="soft" size="sm" icon="i-lucide-timer" class="shrink-0">
                depuis {{ elapsedSince(row.original.job.started_at, now) }}
              </UBadge>
            </template>
            <span v-else-if="now - (waitingSince.get(rowId(row.original)) ?? now) < JOB_WAIT_MS" class="flex items-center gap-2 text-muted">
              <UIcon name="i-lucide-loader-circle" class="size-4 animate-spin" />
              Job en cours de démarrage, GitHub ne l'a pas encore listé…
            </span>
            <span v-else class="text-muted">Job en cours introuvable sur GitHub</span>
          </div>
        </template>
      </UTable>
    </template>
  </UDashboardPanel>

  <USlideover v-model:open="logsOpen" :title="`Journal : ${logsRunner?.name ?? ''}`" :ui="{ content: 'max-w-3xl' }">
    <template #body>
      <pre class="text-xs whitespace-pre-wrap font-mono">{{ logsText }}</pre>
    </template>
  </USlideover>

  <DuplicateRunner v-model:open="duplicateOpen" :source="duplicateSource" :runners="runners" @done="refresh()" />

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
