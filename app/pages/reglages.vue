<script setup lang="ts">
import type { Settings } from '~/types'

const { call } = useBackend()
const updater = useUpdater()
const toast = useToast()

const account = ref<{ login: string } | null>(null)
const token = ref('')
const saving = ref(false)
const settings = ref<Settings | null>(null)
const distros = ref<string[]>([])

onMounted(async () => {
  settings.value = await call<Settings>('settings_get')
  account.value = await call<{ login: string } | null>('auth_status', undefined, { silent: true }).catch(() => null)
  distros.value = await call<string[]>('wsl_distros', undefined, { silent: true }).catch(() => [])
})

async function saveToken() {
  saving.value = true
  try {
    account.value = await call<{ login: string }>('auth_save_token', { token: token.value })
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
          <div v-if="account" class="flex items-center justify-between">
            <span>Connecté en tant que <strong>{{ account.login }}</strong></span>
            <UButton label="Oublier le jeton" color="neutral" variant="outline" @click="forget" />
          </div>
          <form v-else class="space-y-3" @submit.prevent="saveToken">
            <p class="text-sm text-muted">
              Crée un jeton fine-grained limité à tes dépôts, avec les droits
              « Administration : lecture et écriture » et « Actions : lecture ».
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
                Version {{ updater.available.value.version }} disponible.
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
              <UButton label="Rechercher" color="neutral" variant="outline" :loading="updater.checking.value" @click="updater.checkNow" />
              <UButton v-if="updater.available.value" label="Installer et redémarrer" :loading="updater.installing.value" @click="updater.installNow" />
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
            <UButton label="Enregistrer" @click="saveSettings" />
          </div>
        </UCard>
      </div>
    </template>
  </UDashboardPanel>
</template>
