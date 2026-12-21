<script setup lang="ts">
import type { Progress } from '~/types'

defineProps<{ steps: Progress[] }>()

const icon = (s: Progress['state']) =>
  s === 'done' ? 'i-lucide-circle-check' : s === 'failed' ? 'i-lucide-circle-x' : 'i-lucide-loader-circle'
const color = (s: Progress['state']) =>
  s === 'done' ? 'text-success' : s === 'failed' ? 'text-error' : 'text-primary animate-spin'
</script>

<template>
  <ul class="space-y-2">
    <li v-for="s in steps" :key="s.step" class="flex items-start gap-2 text-sm">
      <UIcon :name="icon(s.state)" class="size-5 shrink-0" :class="color(s.state)" />
      <div>
        <p>{{ s.label }}</p>
        <p v-if="s.detail" class="text-error text-xs whitespace-pre-wrap">
          {{ s.detail }}
        </p>
      </div>
    </li>
  </ul>
</template>
