<script setup lang="ts">
import type { RunnerView, System } from '~/types'
import { SYSTEM_LABEL } from '~/types'

const props = defineProps<{ runner: RunnerView }>()

const LOGO: Record<System, string> = {
  windows: 'i-logos-microsoft-windows-icon',
  linux: 'i-logos-linux-tux',
  wsl: 'i-logos-linux-tux',
  macos: 'i-lucide-apple',
}
const system = computed(() => props.runner.system)
const remote = computed(() => props.runner.kind === 'remote')
</script>

<template>
  <div class="flex items-center gap-2 whitespace-nowrap">
    <span class="relative flex size-6 shrink-0 items-center justify-center">
      <!-- Liseré clair en mode sombre : le corps noir du manchot s'y perdrait. -->
      <UIcon
        :name="system ? LOGO[system] : 'i-lucide-circle-help'"
        class="size-5"
        :class="{ 'dark:drop-shadow-[0_0_1px_rgb(255_255_255/0.8)]': system === 'linux' || system === 'wsl' }"
      />
      <!-- WSL : le manchot de Linux, posé sur Windows. -->
      <span v-if="system === 'wsl'" class="absolute -right-0.5 -bottom-0.5 flex rounded-xs bg-default p-0.5">
        <UIcon name="i-logos-microsoft-windows-icon" class="size-2.5" />
      </span>
    </span>
    <div class="leading-tight">
      <div>{{ system ? SYSTEM_LABEL[system] : 'Système inconnu' }}</div>
      <div v-if="remote" class="flex items-center gap-1 text-xs text-dimmed" title="Runner d'une autre machine">
        <UIcon name="i-lucide-server" class="size-3" />
        Distant
      </div>
    </div>
  </div>
</template>
