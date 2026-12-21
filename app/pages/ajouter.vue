<script setup lang="ts">
import type { StepperItem } from '@nuxt/ui'
import type { Prereqs, RepoInfo, Scope, Settings } from '~/types'

const { call } = useBackend()
const progress = useProgress()

// L'état de l'assistant est global (useState) : il survit à un changement de page,
// notamment pendant une installation.
const step = useState('wizard-step', () => 0)
const items: StepperItem[] = [
  { title: 'Dépôt', icon: 'i-lucide-book-marked' },
  { title: 'Type', icon: 'i-lucide-box' },
  { title: 'Runners', icon: 'i-lucide-server' },
  { title: 'Installation', icon: 'i-lucide-download' },
]

// Étape 1 : cible
const target = useState<'repo' | 'org'>('wizard-target', () => 'repo')
const repos = ref<RepoInfo[]>([])
const reposLoading = ref(true)
const repo = useState<RepoInfo | undefined>('wizard-repo', () => undefined)
const org = useState('wizard-org', () => '')
const scope = computed<Scope | null>(() => {
  if (target.value === 'repo') return repo.value ? { kind: 'repo', owner: repo.value.owner, repo: repo.value.name } : null
  return org.value.trim() ? { kind: 'org', org: org.value.trim() } : null
})

// Étape 2 : type et prérequis
const settings = ref<Settings | null>(null)
const prereqs = ref<Prereqs | null>(null)
const checking = ref(false)
const desktop = computed(() => settings.value?.docker_mode === 'desktop')
const ready = computed(() => {
  const p = prereqs.value
  if (!p) return false
  const docker = desktop.value ? p.docker_usable : p.docker_installed && p.docker && p.runner_in_docker_group
  return p.systemd && p.runner_user && docker
})
const checks = computed(() => {
  const p = prereqs.value
  if (!p) return []
  const common = [
    { ok: p.systemd, label: 'systemd actif' },
    { ok: p.runner_user, label: 'Utilisateur « runner »' },
  ]
  return desktop.value
    ? [...common, { ok: p.docker_usable, label: 'Docker Desktop joignable par « runner »' }]
    : [
        ...common,
        { ok: p.docker_installed, label: 'Docker Engine installé' },
        { ok: p.docker, label: 'Docker Engine démarré' },
        { ok: p.runner_in_docker_group, label: '« runner » dans le groupe docker' },
      ]
})

async function checkPrereqs() {
  if (!settings.value?.wsl_distro) return
  checking.value = true
  try {
    prereqs.value = await call<Prereqs>('wsl_prereqs', { distro: settings.value.wsl_distro })
  }
  finally { checking.value = false }
}
async function setDockerMode(mode: 'engine' | 'desktop') {
  if (!settings.value) return
  settings.value = await call<Settings>('settings_set', { settings: { ...settings.value, docker_mode: mode } })
}

async function setupDocker() {
  if (!settings.value?.wsl_distro) return
  checking.value = true
  try {
    prereqs.value = await call<Prereqs>('wsl_setup_docker', { distro: settings.value.wsl_distro })
  }
  finally { checking.value = false }
}
async function prepare() {
  if (!settings.value?.wsl_distro) return
  checking.value = true
  try {
    prereqs.value = await call<Prereqs>('wsl_prepare', { distro: settings.value.wsl_distro })
  }
  finally { checking.value = false }
}

// Étape 3 : noms et étiquettes
const count = useState('wizard-count', () => 1)
const names = useState<string[]>('wizard-names', () => [])
const labels = useState<string[]>('wizard-labels', () => [])
const labelsReady = useState('wizard-labels-ready', () => false)
async function suggest() {
  if (!scope.value) return
  names.value = await call<string[]>('suggest_names', { scope: scope.value, count: count.value })
}
watch(count, () => { if (step.value === 2) suggest() })

// Étape 4 : installation
const installing = useState('wizard-installing', () => false)
const finished = useState<'ok' | 'error' | null>('wizard-finished', () => null)
async function install() {
  if (!scope.value) return
  installing.value = true
  finished.value = null
  await progress.start()
  try {
    await call('runner_add', { request: { scope: scope.value, names: names.value, labels: labels.value } })
    finished.value = 'ok'
  }
  catch { finished.value = 'error' }
  finally {
    progress.stop()
    installing.value = false
  }
}

onMounted(async () => {
  settings.value = await call<Settings>('settings_get')
  if (!labelsReady.value) {
    labels.value = [...settings.value.default_labels]
    labelsReady.value = true
  }
  if (step.value === 1) await checkPrereqs()
  try { repos.value = await call<RepoInfo[]>('repos_list') }
  finally { reposLoading.value = false }
})

/** Recommence un nouvel ajout une fois le précédent terminé. */
function reset() {
  step.value = 0
  repo.value = undefined
  org.value = ''
  count.value = 1
  names.value = []
  labels.value = settings.value ? [...settings.value.default_labels] : []
  finished.value = null
  prereqs.value = null
}

async function next() {
  if (step.value === 0) await checkPrereqs()
  if (step.value === 1) await suggest()
  step.value++
  if (step.value === 3) await install()
}

const canNext = computed(() => {
  if (step.value === 0) return !!scope.value
  if (step.value === 1) return ready.value
  if (step.value === 2) return names.value.length > 0 && names.value.every(n => /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(n))
  return false
})
</script>

<template>
  <UDashboardPanel id="ajouter">
    <template #header>
      <UDashboardNavbar title="Ajouter un runner" />
    </template>

    <template #body>
      <div class="max-w-2xl space-y-6">
        <UStepper v-model="step" :items="items" disabled />

        <!-- 1. Dépôt -->
        <div v-if="step === 0" class="space-y-4">
          <URadioGroup
            v-model="target"
            orientation="horizontal"
            :items="[{ label: 'Un dépôt', value: 'repo' }, { label: 'Une organisation', value: 'org' }]"
          />
          <UFormField v-if="target === 'repo'" label="Dépôt" help="Seuls les dépôts où ton jeton a le droit Administration apparaissent.">
            <USelectMenu
              v-model="repo"
              :items="repos"
              :loading="reposLoading"
              label-key="full_name"
              placeholder="Choisir un dépôt"
              :search-input="{ placeholder: 'Rechercher…' }"
              class="w-full"
            />
          </UFormField>
          <UFormField v-else label="Organisation" help="Un runner d'organisation sert tous ses dépôts.">
            <UInput v-model="org" placeholder="mon-organisation" class="w-full" />
          </UFormField>
        </div>

        <!-- 2. Type -->
        <div v-else-if="step === 1" class="space-y-4">
          <URadioGroup
            model-value="wsl"
            :items="[
              { label: 'Linux dans WSL2', description: 'Jobs en conteneurs Docker', value: 'wsl' },
              { label: 'Windows natif', description: 'Disponible en v0.2', value: 'windows', disabled: true },
            ]"
          />
          <UAlert
            v-if="!settings?.wsl_distro"
            color="warning"
            variant="subtle"
            title="Aucune distribution WSL choisie"
            :actions="[{ label: 'Ouvrir les réglages', to: '/reglages' }]"
          />
          <UCard v-else>
            <template #header>
              <div class="flex items-center justify-between">
                <span>Prérequis dans {{ settings.wsl_distro }}</span>
                <UButton icon="i-lucide-refresh-cw" size="sm" color="neutral" variant="ghost" :loading="checking" @click="checkPrereqs" />
              </div>
            </template>
            <URadioGroup
              :model-value="settings.docker_mode"
              orientation="horizontal"
              legend="Docker utilisé par les runners"
              class="mb-4"
              :items="[
                { label: 'Docker Desktop (Windows)', value: 'desktop' },
                { label: 'Docker Engine dans la distribution', value: 'engine' },
              ]"
              @update:model-value="(v: string) => setDockerMode(v as 'engine' | 'desktop')"
            />
            <UAlert
              v-if="prereqs && !desktop && !prereqs.docker_installed && prereqs.docker_usable"
              color="info"
              variant="subtle"
              icon="i-lucide-info"
              title="Docker Desktop répond déjà dans cette distribution"
              description="Pas besoin d'installer Docker Engine : choisis « Docker Desktop » ci-dessus."
              class="mb-4"
            />
            <ul v-if="prereqs" class="space-y-2 text-sm">
              <li v-for="item in checks" :key="item.label" class="flex items-center gap-2">
                <UIcon :name="item.ok ? 'i-lucide-circle-check' : 'i-lucide-circle-x'" :class="item.ok ? 'text-success' : 'text-error'" class="size-4" />
                {{ item.label }}
              </li>
            </ul>
            <p v-if="prereqs && !prereqs.systemd" class="mt-3 text-sm text-muted">
              Active systemd : ajoute <code>[boot]</code> puis <code>systemd=true</code> dans <code>/etc/wsl.conf</code>,
              puis lance <code>wsl --shutdown</code> dans PowerShell.
            </p>
            <p v-if="prereqs && prereqs.systemd && desktop && !prereqs.docker_usable" class="mt-3 text-sm text-muted">
              Lance Docker Desktop et active l'intégration WSL pour {{ settings.wsl_distro }}
              (Settings, Resources, WSL integration), puis actualise. Si « runner » n'existe pas encore,
              prépare d'abord la distribution.
            </p>
            <div v-if="prereqs && prereqs.systemd && !desktop && (!prereqs.docker_installed || !prereqs.docker)" class="mt-3 space-y-2">
              <p v-if="!prereqs.docker_installed" class="text-sm text-muted">
                Docker Engine n'est pas installé dans la distribution. L'appli peut l'installer avec le script officiel
                de Docker (get.docker.com), puis le démarrer et l'activer au démarrage de WSL.
              </p>
              <p v-else class="text-sm text-muted">
                Docker Engine est installé mais arrêté. L'appli peut le démarrer et l'activer au démarrage de WSL.
              </p>
              <UButton
                :label="prereqs.docker_installed ? 'Démarrer Docker Engine' : 'Installer Docker Engine'"
                icon="i-lucide-container"
                :loading="checking"
                @click="setupDocker"
              />
            </div>
            <template v-if="prereqs && prereqs.systemd && (!prereqs.runner_user || (!prereqs.runner_in_docker_group && (desktop || prereqs.docker_installed)))" #footer>
              <UButton label="Préparer la distribution" icon="i-lucide-wand-sparkles" :loading="checking" @click="prepare" />
            </template>
          </UCard>
        </div>

        <!-- 3. Runners -->
        <div v-else-if="step === 2" class="space-y-4">
          <UFormField label="Nombre de runners">
            <UInputNumber v-model="count" :min="1" :max="8" />
          </UFormField>
          <UFormField label="Noms" help="Lettres, chiffres, tirets, points et soulignés.">
            <div class="space-y-2">
              <UInput v-for="(_, i) in names" :key="i" v-model="names[i]" class="w-full" />
            </div>
          </UFormField>
          <UFormField label="Étiquettes" help="Ajoutées automatiquement : self-hosted, Linux, X64.">
            <UInputTags v-model="labels" placeholder="Ajouter une étiquette" class="w-full" />
          </UFormField>
        </div>

        <!-- 4. Installation -->
        <div v-else class="space-y-4">
          <ProgressList :steps="progress.steps.value" />
          <UAlert v-if="finished === 'ok'" color="success" variant="subtle" title="Runners installés et démarrés" :actions="[{ label: 'Voir les runners', to: '/' }]" />
          <UAlert v-if="finished === 'error'" color="error" variant="subtle" title="L'installation a échoué" description="Ce qui avait été créé pour le runner en échec a été annulé." />
          <UButton v-if="finished" label="Ajouter d'autres runners" icon="i-lucide-plus" color="neutral" variant="outline" @click="reset" />
        </div>

        <div v-if="step < 3" class="flex justify-between">
          <UButton label="Retour" color="neutral" variant="ghost" :disabled="step === 0" @click="step--" />
          <UButton :label="step === 2 ? 'Installer' : 'Suivant'" trailing-icon="i-lucide-arrow-right" :disabled="!canNext" @click="next" />
        </div>
      </div>
    </template>
  </UDashboardPanel>
</template>
