<script setup lang="ts">
import type { NavigationMenuItem } from '@nuxt/ui'

const updater = useUpdater()

const items: NavigationMenuItem[] = [
  { label: 'Runners', icon: 'i-lucide-server', to: '/' },
  { label: 'Ajouter un runner', icon: 'i-lucide-plus', to: '/ajouter' },
  { label: 'Réglages', icon: 'i-lucide-settings', to: '/reglages' },
]
</script>

<template>
  <UApp :toaster="{ position: 'bottom-right' }">
    <UBanner
      v-if="updater.available.value"
      id="mise-a-jour"
      icon="i-lucide-download"
      color="primary"
      :title="updater.installing.value
        ? `Installation de RunnerDeck ${updater.available.value.version}… ${updater.percent.value ?? ''}${updater.percent.value !== null ? ' %' : ''}`
        : updater.waitingBusy.value !== null
          ? `RunnerDeck ${updater.available.value.version} est prêt : installation automatique dès qu'aucun runner n'exécute de job${updater.waitingBusy.value > 0 ? ` (${updater.waitingBusy.value} occupé${updater.waitingBusy.value > 1 ? 's' : ''})` : ''}.`
          : `RunnerDeck ${updater.available.value.version} est disponible. Les runners continuent de tourner pendant la mise à jour.`"
      :actions="updater.installing.value ? [] : [{ label: updater.waitingBusy.value !== null ? 'Installer maintenant' : 'Installer et redémarrer', color: 'neutral', variant: 'outline', onClick: updater.installNow }]"
    />
    <UDashboardGroup>
      <UDashboardSidebar :default-size="16" :min-size="12" :max-size="22">
        <template #header>
          <div class="flex items-center gap-2 px-1 font-semibold">
            <UIcon name="i-lucide-layers" class="size-5 text-primary" />
            RunnerDeck
          </div>
        </template>
        <UNavigationMenu :items="items" orientation="vertical" />
      </UDashboardSidebar>
      <NuxtPage />
    </UDashboardGroup>
  </UApp>
</template>
