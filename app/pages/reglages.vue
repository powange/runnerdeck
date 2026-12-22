<script setup lang="ts">
import { openUrl } from '@tauri-apps/plugin-opener'
import type { Account, ServerSettings, ServerState, Settings } from '~/types'
import { tokenWarning } from '~/types'

const { call } = useBackend()
const updater = useUpdater()
const toast = useToast()

/** Formulaire GitHub de création d'un jeton fine-grained, nom et droits déjà remplis. */
const NEW_TOKEN_URL = `https://github.com/settings/personal-access-tokens/new?${new URLSearchParams({
  name: 'RunnerDeck',
  description: 'Gestion des runners GitHub Actions',
  administration: 'write',
  actions: 'read',
})}`

const account = ref<Account | null>(null)
const tokenAlert = computed(() => tokenWarning(account.value?.days_left ?? null))
const token = ref('')
const saving = ref(false)
const settings = ref<Settings | null>(null)
const distros = ref<string[]>([])

onMounted(async () => {
  call<ServerSettings>('server_get', undefined, { silent: true }).then(applyServer).catch(() => {})
  settings.value = await call<Settings>('settings_get')
  account.value = await call<Account | null>('auth_status', undefined, { silent: true }).catch(() => null)
  distros.value = await call<string[]>('wsl_distros', undefined, { silent: true }).catch(() => [])
})

async function saveToken() {
  saving.value = true
  try {
    account.value = await call<Account>('auth_save_token', { token: token.value })
    toast.add({ title: `Connecté en tant que ${account.value.login}`, color: 'success' })
  }
  finally {
    token.value = '' // le jeton ne reste jamais dans l'interface
    saving.value = false
  }
}

async function forget() {
  await call('auth_forget')
  account.value = null
}

// Serveur de mesures des autres machines
const SERVER_HELP_URL = 'https://github.com/powange/runnerdeck/blob/main/deploy/README.md'
const server = ref<ServerSettings>({ url: '', has_key: false })
const serverUrl = ref('')
const serverKey = ref('')
const serverTesting = ref(false)
const serverResult = ref<{ ok: boolean, title: string, lines: string[] } | null>(null)
function applyServer(s: ServerSettings) {
  server.value = s
  serverUrl.value = s.url
  serverKey.value = '' // la clé ne reste jamais dans l'interface
}
async function testServer() {
  serverTesting.value = true
  serverResult.value = null
  try {
    const s = await call<ServerState>('server_test', { url: serverUrl.value, key: serverKey.value }, { silent: true })
    serverResult.value = {
      ok: true,
      title: `Le serveur répond (version ${s.version})`,
      lines: s.machines.length
        ? s.machines.map((m) => {
            const seen = m.age_secs > 20 ? `, muette depuis ${m.age_secs < 120 ? `${m.age_secs} s` : `${Math.round(m.age_secs / 60)} min`}` : ''
            const names = m.runners.map(r => r.name).join(', ') || (m.paused ? 'connectée, mesure à la demande' : 'aucun runner en marche')
            return `${m.machine} : ${names}${seen}`
          })
        : ['Aucune machine ne lui envoie encore de mesures. Relie-lui RunnerDeck sur chaque PC, ou installe l\'agent sur les machines Linux.'],
    }
  }
  catch (e) {
    serverResult.value = { ok: false, title: 'Le test a échoué', lines: [e instanceof Error ? e.message : String(e)] }
  }
  finally {
    serverTesting.value = false
  }
}
async function saveServer() {
  applyServer(await call<ServerSettings>('server_save', { url: serverUrl.value, key: serverKey.value }))
  toast.add({ title: 'Serveur enregistré', color: 'success' })
}
async function forgetServer() {
  await call('server_forget')
  applyServer({ url: '', has_key: false })
  serverResult.value = null
}

// Nettoyage du disque
const cleaning = ref(false)
const includeWork = ref(false)
const cleanupReport = ref('')
async function cleanup() {
  cleaning.value = true
  cleanupReport.value = ''
  try {
    cleanupReport.value = await call<string>('disk_cleanup', { includeWork: includeWork.value })
    settings.value = await call<Settings>('settings_get')
    toast.add({ title: 'Nettoyage terminé', color: 'success' })
  }
  catch { /* toast déjà affiché */ }
  finally {
    cleaning.value = false
  }
}
const lastCleanup = computed(() => settings.value?.last_cleanup
  ? new Date(settings.value.last_cleanup * 1000).toLocaleString('fr-FR', { dateStyle: 'long', timeStyle: 'short' })
  : null)

function formatDate(d: string) {
  return new Date(`${d}T00:00:00Z`).toLocaleDateString('fr-FR', { dateStyle: 'long', timeZone: 'UTC' })
}

async function saveSettings() {
  if (!settings.value) return
  settings.value = await call<Settings>('settings_set', { settings: settings.value })
  toast.add({ title: 'Réglages enregistrés', color: 'success' })
}
</script>

<template>
  <UDashboardPanel id="reglages">
    <template #header>
      <UDashboardNavbar title="Réglages" />
    </template>

    <template #body>
      <div class="max-w-2xl space-y-6">
        <UCard>
          <template #header>
            Connexion GitHub
          </template>
          <div v-if="account" class="space-y-3">
            <div class="flex items-center justify-between">
              <div>
                <p>Connecté en tant que <strong>{{ account.login }}</strong></p>
                <p v-if="account.expires" class="text-sm text-muted">
                  Le jeton expire le {{ formatDate(account.expires) }}.
                </p>
                <p v-else class="text-sm text-muted">
                  GitHub n'indique pas de date d'expiration pour ce jeton.
                </p>
              </div>
              <UButton label="Oublier le jeton" color="neutral" variant="outline" @click="forget" />
            </div>
            <UAlert
              v-if="tokenAlert"
              :title="tokenAlert"
              description="Crée un nouveau jeton avec les mêmes droits, clique sur « Oublier le jeton » puis enregistre le nouveau."
              :color="(account.days_left ?? 0) < 0 ? 'error' : 'warning'"
              variant="subtle"
              icon="i-lucide-key-round"
            />
          </div>
          <form v-else class="space-y-3" @submit.prevent="saveToken">
            <p class="text-sm text-muted">
              <a
                :href="NEW_TOKEN_URL"
                class="text-primary hover:underline"
                @click.prevent="openUrl(NEW_TOKEN_URL)"
              >Crée un jeton fine-grained sur GitHub</a>
              avec les droits « Administration : lecture et écriture » et « Actions : lecture ».
              Le lien ouvre le formulaire avec ces droits déjà remplis : il te reste à choisir tes dépôts
              et la durée de validité, puis à coller le jeton ici.
              Il est rangé dans le Gestionnaire d'identification Windows et n'est jamais affiché.
            </p>
            <UFormField label="Jeton">
              <UInput v-model="token" type="password" autocomplete="off" class="w-full" />
            </UFormField>
            <UButton type="submit" label="Enregistrer" :loading="saving" :disabled="!token" />
          </form>
        </UCard>

        <UCard>
          <template #header>
            Mises à jour de l'appli
          </template>
          <div class="flex items-center justify-between gap-4">
            <div class="text-sm">
              <p>Version installée : <strong>{{ updater.current.value || '…' }}</strong></p>
              <p v-if="updater.available.value">
                Version {{ updater.available.value.version }} disponible<template v-if="updater.waitingText.value"> : {{ updater.waitingText.value }}</template>.
              </p>
              <p v-else-if="!updater.checking.value && !updater.lastError.value" class="text-muted">
                L'appli vérifie seule toutes les heures.
              </p>
              <USwitch
                v-model="updater.auto.value"
                class="mt-3"
                label="Installer automatiquement"
                description="Attend qu'aucun runner créé par l'appli n'exécute de job, puis installe et redémarre l'appli."
              />
              <p v-if="updater.lastError.value" class="text-error">
                {{ updater.errorKind.value === 'install' ? 'Installation impossible' : 'Vérification impossible' }} : {{ updater.lastError.value }}
              </p>
            </div>
            <div class="flex gap-2">
              <UButton label="Rechercher" color="neutral" variant="outline" :loading="updater.checking.value" :disabled="updater.installing.value" @click="updater.checkNow" />
              <UButton v-if="updater.available.value" label="Installer et redémarrer" :loading="updater.installing.value || updater.preparing.value" @click="updater.requestInstall" />
            </div>
          </div>
        </UCard>

        <UCard v-if="settings">
          <template #header>
            Runners
          </template>
          <div class="space-y-4">
            <UFormField label="Distribution WSL">
              <USelect :model-value="settings.wsl_distro ?? undefined" @update:model-value="(v: string) => { if (settings) settings.wsl_distro = v }" :items="distros" placeholder="Choisir une distribution" class="w-64" />
            </UFormField>
            <UFormField
              label="Docker utilisé par les runners"
              :help="settings.docker_mode === 'desktop'
                ? 'Docker Desktop doit tourner, avec l\'intégration WSL activée pour la distribution. S\'il ne répond pas, les runners sont mis en pause puis relancés quand il revient.'
                : 'Docker Engine tourne dans la distribution comme service systemd, sans dépendre d\'une appli Windows.'"
            >
              <USelect
                v-model="settings.docker_mode"
                :items="[
                  { label: 'Docker Engine dans la distribution', value: 'engine' },
                  { label: 'Docker Desktop (intégration WSL)', value: 'desktop' },
                ]"
                class="w-80"
              />
            </UFormField>
            <UFormField label="Actualisation (secondes)">
              <UInputNumber v-model="settings.refresh_seconds" :min="5" :max="600" />
            </UFormField>
            <UFormField label="Préfixe des noms (WSL)">
              <UInput v-model="settings.wsl_name_prefix" />
            </UFormField>
            <UFormField label="Étiquettes par défaut (WSL)">
              <UInputTags v-model="settings.default_labels" class="w-full" />
            </UFormField>
            <UFormField label="Préfixe des noms (Windows)">
              <UInput v-model="settings.win_name_prefix" />
            </UFormField>
            <UFormField label="Étiquettes par défaut (Windows)">
              <UInputTags v-model="settings.win_default_labels" class="w-full" />
            </UFormField>
            <USwitch
              v-model="settings.start_with_windows"
              label="Démarrer avec Windows"
              description="RunnerDeck se lance, fenêtre cachée, à l'ouverture de session : le garde-fou Docker Desktop et le maintien de WSL tournent sans que tu ouvres l'appli."
            />
            <USwitch
              v-model="settings.weekly_cleanup"
              label="Nettoyer le disque chaque semaine"
              description="Docker et anciens journaux uniquement, sans arrêter les runners (voir plus bas)."
            />
            <UButton label="Enregistrer" @click="saveSettings" />
          </div>
        </UCard>

        <UCard>
          <template #header>
            Runners des autres machines
          </template>
          <form class="space-y-4" @submit.prevent="saveServer">
            <p class="text-sm text-muted">
              Un petit serveur, par exemple dans Portainer, rassemble le CPU et la mémoire des runners de
              toutes tes machines. Règle-le dans RunnerDeck sur chaque PC : l'appli y lit les chiffres des
              autres et y envoie les siens. Une machine Linux sans RunnerDeck utilise l'agent.
              <a
                :href="SERVER_HELP_URL"
                class="text-primary hover:underline"
                @click.prevent="openUrl(SERVER_HELP_URL)"
              >Voir comment l'installer</a>
            </p>
            <UFormField label="Adresse du serveur">
              <UInput v-model="serverUrl" placeholder="http://192.168.1.20:8787" autocomplete="off" class="w-full" />
            </UFormField>
            <UFormField
              label="Clé d'accès"
              :help="server.has_key ? 'Une clé est enregistrée. Laisse vide pour la garder.' : 'La valeur de RUNNERDECK_CLE. Elle est rangée dans le Gestionnaire d\'identification Windows.'"
            >
              <UInput v-model="serverKey" type="password" autocomplete="off" class="w-full" />
            </UFormField>
            <UAlert
              v-if="serverResult"
              :title="serverResult.title"
              :color="serverResult.ok ? 'success' : 'error'"
              variant="subtle"
              :icon="serverResult.ok ? 'i-lucide-circle-check' : 'i-lucide-circle-alert'"
            >
              <template #description>
                <p v-for="line in serverResult.lines" :key="line">
                  {{ line }}
                </p>
              </template>
            </UAlert>
            <div class="flex gap-2">
              <UButton type="submit" label="Enregistrer" :disabled="!serverUrl.trim() || !(serverKey || server.has_key)" />
              <UButton label="Tester" color="neutral" variant="outline" :loading="serverTesting" :disabled="!serverUrl.trim() || !(serverKey || server.has_key)" @click="testServer" />
              <UButton v-if="server.url" label="Oublier le serveur" color="neutral" variant="ghost" @click="forgetServer" />
            </div>
          </form>
        </UCard>

        <UCard v-if="settings">
          <template #header>
            Espace disque (runners WSL)
          </template>
          <div class="space-y-3">
            <p class="text-sm text-muted">
              Supprime les conteneurs arrêtés, les images Docker inutilisées et le cache de build de plus
              de 7 jours, ainsi que les journaux des runners de plus de 7 jours.
              <template v-if="settings.docker_mode === 'desktop'">
                Avec Docker Desktop, le moteur est partagé avec le reste du PC : tes propres images
                inutilisées depuis plus de 7 jours sont aussi supprimées.
              </template>
            </p>
            <UCheckbox
              v-model="includeWork"
              label="Vider aussi les dossiers de travail des runners libres"
              description="Chaque runner libre est arrêté quelques secondes, le temps du nettoyage. Le prochain job refera un checkout complet."
            />
            <div class="flex items-center gap-3">
              <UButton icon="i-lucide-brush-cleaning" label="Libérer de l'espace" :loading="cleaning" :disabled="!settings.wsl_distro" @click="cleanup" />
              <span v-if="lastCleanup" class="text-xs text-muted">Dernier nettoyage : {{ lastCleanup }}</span>
            </div>
            <pre v-if="cleanupReport" class="text-xs whitespace-pre-wrap font-mono bg-elevated rounded p-3">{{ cleanupReport }}</pre>
          </div>
        </UCard>
      </div>
    </template>
  </UDashboardPanel>
</template>
