<script setup lang="ts">
// One empty and loading state for every table: skeleton bars while loading, otherwise a short message.
defineProps<{ loading?: boolean; text: string }>()
</script>
<template>
  <div v-if="loading" class="skeleton" role="status" aria-busy="true" aria-label="Loading">
    <span v-for="n in 4" :key="n" class="bar" :style="{ width: 100 - n * 9 + '%' }" />
  </div>
  <div v-else class="none" role="status">
    <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 7l9-4 9 4-9 4-9-4z"/><path d="M3 7v10l9 4 9-4V7"/></svg>
    <p>{{ text }}</p>
    <slot />
  </div>
</template>
<style scoped>
.skeleton { display: grid; gap: 10px; padding: 16px 14px; }
.bar { display: block; height: 14px; border-radius: 6px; background: var(--muted); animation: pulse 1.4s ease-in-out infinite; }
.none { display: grid; justify-items: center; gap: 6px; padding: 24px 14px; color: var(--muted-foreground); text-align: center; }
.none p { margin: 0; }
@keyframes pulse { 50% { opacity: .5; } }
@media (prefers-reduced-motion: reduce) { .bar { animation: none; } }
</style>
