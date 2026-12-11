<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { dismiss, ui } from '../ui'
const host = ref<HTMLElement | null>(null)
const target = ref<HTMLElement | string>('body')
let mounted = false
let generation = 0
async function sync() {
  const request = ++generation
  if (!mounted) return
  const dialogs = document.querySelectorAll<HTMLDialogElement>('dialog[open].app-dialog')
  const destination = dialogs[dialogs.length - 1] ?? document.body
  const el = host.value
  if (el?.matches(':popover-open')) el.hidePopover()
  target.value = destination
  await nextTick()
  if (!mounted || request !== generation || !ui.toasts.length) return
  if (host.value && typeof host.value.showPopover === 'function') host.value.showPopover()
}
watch(() => ui.toasts.length, () => void sync(), { flush: 'post' })
onMounted(() => {
  mounted = true
  document.addEventListener('stemic-dialog-change', sync)
  void sync()
})
onUnmounted(() => {
  mounted = false
  generation++
  document.removeEventListener('stemic-dialog-change', sync)
})
</script>
<template>
  <Teleport :to="target">
    <aside v-show="ui.toasts.length" ref="host" popover="manual" class="toast-host" aria-label="Notifications">
      <div v-for="toast in ui.toasts" :key="toast.id" class="toast" :class="toast.kind">
        <span :role="toast.kind === 'error' ? 'alert' : 'status'">{{ toast.text }}</span>
        <button type="button" class="btn btn-ghost btn-sm" aria-label="Dismiss notification" @click="dismiss(toast.id)">×</button>
      </div>
    </aside>
  </Teleport>
</template>
<style scoped>
.toast-host { position:fixed; inset:16px 16px auto auto; margin:0; padding:0; border:0; background:transparent; color:var(--foreground); width:min(360px,calc(100vw - 32px)); max-height:45dvh; overflow:auto; z-index:1000; pointer-events:none; }
.toast-host:popover-open { display:grid; gap:8px; }
.toast { pointer-events:auto; display:flex; justify-content:space-between; align-items:center; gap:12px; padding:10px 12px; border:1px solid var(--border); border-inline-start:4px solid var(--success); border-radius:var(--radius-md); background:var(--card); color:var(--foreground); box-shadow:var(--shadow-md); }
.toast.error { border-inline-start-color:var(--destructive); }.toast.warning { border-inline-start-color:var(--warning); }
@media(max-width:600px){.toast-host{inset:auto 8px max(8px,env(safe-area-inset-bottom)) 8px;width:auto;max-width:none}}
@supports not selector(:popover-open){.toast-host{display:grid;gap:8px}}
</style>
