<script setup lang="ts">
const updater = useUpdater()

const busy = computed(() => updater.choiceBusy.value ?? [])
const title = computed(() => {
  const n = busy.value.length
  if (!n) return 'État des runners inconnu'
  return n > 1 ? `${n} runners de ce PC sont occupés` : 'Un runner de ce PC est occupé'
})
</script>

<template>
  <UModal
    v-model:open="updater.choiceOpen.value"
    :title="title"
    :description="`Quand installer RunnerDeck ${updater.available.value?.version ?? ''} ?`"
  >
    <template #body>
      <div class="space-y-4">
        <ul v-if="busy.length" class="space-y-2">
          <li v-for="r in busy" :key="`${r.scope_label}/${r.name}`" class="flex items-start gap-2 text-sm">
            <UIcon name="i-lucide-loader" class="mt-0.5 size-4 shrink-0 text-warning" />
            <div class="min-w-0">
              <p class="font-medium">
                {{ r.name }}
              </p>
              <p class="truncate text-muted">
                {{ r.job ? [r.job.workflow, r.job.name].filter(Boolean).join(' · ') : r.scope_label }}
              </p>
            </div>
          </li>
        </ul>
        <p v-else class="text-sm">
          L'appli n'a pas réussi à vérifier si des runners de ce PC exécutent un job.
        </p>
        <p class="text-sm text-muted">
          Si tu attends, l'appli s'installera et redémarrera toute seule dès que les runners de ce PC
          seront libres. Si tu installes de suite, les jobs continuent normalement pendant le redémarrage de l'appli.
        </p>
      </div>
    </template>
    <template #footer>
      <div class="flex w-full flex-wrap justify-end gap-2">
        <UButton label="Installer et redémarrer de suite" color="neutral" variant="outline" @click="updater.installNow" />
        <UButton label="Attendre que les runners soient libres" @click="updater.installWhenIdle" />
      </div>
    </template>
  </UModal>
</template>
