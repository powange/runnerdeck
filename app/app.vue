<script setup lang="ts">
import type { ButtonProps, NavigationMenuItem } from '@nuxt/ui'

const updater = useUpdater()

const bannerActions = computed<ButtonProps[]>(() => {
  if (updater.installing.value) return []
  const waiting = updater.waitingBusy.value !== null
  const actions: ButtonProps[] = [{
    label: waiting ? 'Installer maintenant' : 'Installer et redémarrer',
    color: 'neutral',
    variant: 'outline',
    loading: updater.preparing.value,
    onClick: () => updater.requestInstall(),
  }]
  // L'attente automatique se coupe dans les réglages, pas ici.
  if (waiting && !updater.auto.value) {
    actions.push({ label: 'Annuler', color: 'neutral', variant: 'outline', onClick: () => updater.cancelWait() })
  }
  return actions
})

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
          ? `RunnerDeck ${updater.available.value.version} : ${updater.waitingText.value}.`
          : `RunnerDeck ${updater.available.value.version} est disponible. Les runners continuent de tourner pendant la mise à jour.`"
      :actions="bannerActions"
    />
    <UpdateChoice />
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
