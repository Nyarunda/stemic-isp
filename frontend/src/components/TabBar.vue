<script setup lang="ts">
// A row of page tabs. The page owns which one is open (see useTab), so a refresh or a shared link keeps it.
defineProps<{ tabs: { key: string; label: string }[]; modelValue: string; label?: string }>()
defineEmits<{ 'update:modelValue': [key: string] }>()
</script>

<template>
  <div class="tabs" role="tablist" :aria-label="label ?? 'Sections'">
    <button
      v-for="t in tabs" :key="t.key" class="tab" :class="{ active: modelValue === t.key }" role="tab" type="button"
      :aria-selected="modelValue === t.key" @click="$emit('update:modelValue', t.key)"
    >{{ t.label }}</button>
  </div>
</template>

<style scoped>
.tabs { display: flex; gap: 4px; overflow-x: auto; overflow-y: hidden; scrollbar-width: none; border-bottom: 1px solid var(--border); }
.tab { appearance: none; background: none; border: 0; border-bottom: 2px solid transparent; padding: 8px 12px; margin-bottom: -1px; font: inherit; font-weight: 500; color: var(--muted-foreground); cursor: pointer; white-space: nowrap; }
.tab:hover { color: var(--foreground); }
.tab.active { color: var(--foreground); border-bottom-color: var(--foreground); }
.tab:focus-visible { outline: 2px solid var(--ring); outline-offset: -2px; border-radius: var(--radius-sm); }
</style>
