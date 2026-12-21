<script setup lang="ts">
import type { NavigationMenuItem } from '@nuxt/ui'

const items: NavigationMenuItem[] = [
  { label: 'Runners', icon: 'i-lucide-server', to: '/' },
  { label: 'Ajouter un runner', icon: 'i-lucide-plus', to: '/ajouter' },
  { label: 'Réglages', icon: 'i-lucide-settings', to: '/reglages' },
]
</script>

<template>
  <UApp :toaster="{ position: 'bottom-right' }">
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
