<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
// A window for the public WiFi page: rises from the bottom on a phone, centred on a larger screen.
// It takes the page's own colours so it matches whatever theme the ISP picked.
const props = defineProps<{ title: string; vars: Record<string, string>; busy?: boolean }>()
const emit = defineEmits<{ close: [] }>()
const dialog = ref<HTMLDialogElement | null>(null)
let opener: HTMLElement | null = null
let overflow = ''
onMounted(async () => {
  opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
  overflow = document.body.style.overflow
  document.body.style.overflow = 'hidden'
  await nextTick()
  if (dialog.value && !dialog.value.open) dialog.value.showModal()
  dialog.value?.focus()
})
onBeforeUnmount(() => {
  dialog.value?.close()
  document.body.style.overflow = overflow
  if (opener?.isConnected) opener.focus()
})
function close() { if (!props.busy) emit('close') }
// A tap on the dimmed area (the dialog element itself, outside its panel) closes it.
function backdrop(event: MouseEvent) { if (event.target === dialog.value) close() }
</script>

<template>
  <Teleport to="body">
    <dialog ref="dialog" class="sheet" :style="vars" :aria-label="title" aria-modal="true" tabindex="-1" @cancel.prevent="close" @click="backdrop">
      <div class="panel">
        <header>
          <h2>{{ title }}</h2>
          <button type="button" class="x" :disabled="busy" aria-label="Close" @click="close">×</button>
        </header>
        <div class="body"><slot /></div>
      </div>
    </dialog>
  </Teleport>
</template>

<style scoped>
.sheet { border: 0; padding: 0; background: transparent; width: 100%; max-width: 100%; max-height: 100dvh; margin: auto 0 0; color: var(--text); font-family: inherit; }
.sheet::backdrop { background: rgba(15, 23, 42, 0.55); backdrop-filter: blur(2px); }
.panel { background: var(--card); border-radius: 22px 22px 0 0; box-shadow: 0 -10px 40px rgba(15, 23, 42, 0.25); max-height: 92dvh; overflow: auto; animation: rise 0.22s ease-out; }
header { display: flex; align-items: center; justify-content: space-between; padding: 16px 18px 6px; }
h2 { margin: 0; font-size: 19px; }
.x { width: 38px; height: 38px; border: 0; border-radius: 50%; background: var(--bg); color: var(--text); font-size: 22px; line-height: 1; cursor: pointer; }
.body { padding: 8px 18px 22px; display: flex; flex-direction: column; gap: 12px; }
@media (min-width: 560px) {
  .sheet { margin: auto; width: 440px; }
  .panel { border-radius: 20px; }
}
@keyframes rise { from { transform: translateY(24px); opacity: 0; } to { transform: none; opacity: 1; } }
@media (prefers-reduced-motion: reduce) { .panel { animation: none; } }
</style>
