<script setup lang="ts">
import { dismiss, ui } from '../ui'
</script>
<template>
  <aside v-if="ui.toasts.length" class="toast-host" aria-label="Notifications">
    <div v-for="toast in ui.toasts" :key="toast.id" class="toast" :class="toast.kind">
      <span :role="toast.kind === 'error' ? 'alert' : 'status'">{{ toast.text }}</span>
      <button type="button" class="btn btn-ghost btn-sm" aria-label="Dismiss notification" @click="dismiss(toast.id)">×</button>
    </div>
  </aside>
</template>
<style scoped>
.toast-host { display:grid; gap:8px; padding:12px 16px; max-width:1200px; margin:auto; width:100%; }
.toast { display:flex; justify-content:space-between; align-items:center; gap:12px; padding:10px 12px; border:1px solid var(--border); border-inline-start:4px solid var(--success); border-radius:var(--radius-md); background:var(--card); color:var(--foreground); }
.toast.error { border-inline-start-color:var(--destructive); }.toast.warning { border-inline-start-color:var(--warning); }
</style>
