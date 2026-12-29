<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
export interface Action { key: string; label: string; destructive?: boolean }
const props = defineProps<{ actions: Action[]; label: string; disabled?: boolean }>()
const emit = defineEmits<{ select: [key: string] }>()
const route = useRoute()
const trigger = ref<HTMLButtonElement | null>(null)
const menu = ref<HTMLElement | null>(null)
const open = ref(false)
const position = ref({ top: '0px', left: '0px' })
function buttons() { return Array.from(menu.value?.querySelectorAll<HTMLButtonElement>('button') ?? []) }
function close(restore = false) { open.value = false; if (restore) trigger.value?.focus() }
function place() {
  if (!open.value || !trigger.value || !menu.value) return
  const r = trigger.value.getBoundingClientRect()
  if (r.bottom < 0 || r.top > window.innerHeight || r.right < 0 || r.left > window.innerWidth) { close(); return }
  const width = menu.value.offsetWidth, height = menu.value.offsetHeight
  position.value = { left: Math.max(8, Math.min(r.right - width, window.innerWidth - width - 8)) + 'px', top: Math.max(8, r.bottom + height + 8 <= window.innerHeight ? r.bottom + 4 : r.top - height - 4) + 'px' }
}
async function show(last = false) {
  if (props.disabled || !props.actions.length) return
  open.value = true
  await nextTick()
  if (!open.value) return
  place()
  const list = buttons()
  ;(last ? list[list.length - 1] : list[0])?.focus()
}
function keydown(event: KeyboardEvent) {
  if (event.key === 'Escape' && open.value) { event.preventDefault(); close(true); return }
  if (event.key === 'Tab' && open.value) { close(true); return }
  if (!['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) return
  event.preventDefault()
  if (!open.value) { void show(event.key === 'ArrowUp' || event.key === 'End'); return }
  const list = buttons(), index = list.indexOf(document.activeElement as HTMLButtonElement)
  if (list.length) list[event.key === 'Home' ? 0 : event.key === 'End' ? list.length - 1 : (index + (event.key === 'ArrowUp' ? -1 : 1) + list.length) % list.length]?.focus()
}
function outside(event: PointerEvent) { if (event.target instanceof Node && !trigger.value?.contains(event.target) && !menu.value?.contains(event.target)) close() }
function choose(key: string) { if (props.disabled) return; close(true); emit('select', key) }
function scroll(event: Event) { if (event.target instanceof Node && menu.value?.contains(event.target)) return; if (open.value) close(true) }
watch(() => route.fullPath, () => close())
watch(() => props.disabled, value => { if (value) close() })
onMounted(() => { document.addEventListener('pointerdown', outside); window.addEventListener('resize', place); window.addEventListener('scroll', scroll, true) })
onBeforeUnmount(() => { document.removeEventListener('pointerdown', outside); window.removeEventListener('resize', place); window.removeEventListener('scroll', scroll, true) })
</script>
<template>
  <button
    v-if="actions.length"
    ref="trigger"
    class="icon-btn"
    type="button"
    :aria-label="label"
    aria-haspopup="menu"
    :aria-expanded="open"
    :disabled="disabled"
    @keydown="keydown"
    @click="open ? close(true) : show()"
  >
    <svg viewBox="0 0 20 20" width="16" height="16" fill="currentColor" aria-hidden="true">
      <circle cx="4" cy="10" r="1.5" />
      <circle cx="10" cy="10" r="1.5" />
      <circle cx="16" cy="10" r="1.5" />
    </svg>
  </button>
  <Teleport to="body">
    <div v-if="open" ref="menu" class="row-menu" role="menu" :aria-label="label" :style="position" @keydown="keydown">
      <button v-for="action in actions" :key="action.key" type="button" role="menuitem" tabindex="-1" :class="{ destructive: action.destructive }" @click="choose(action.key)">{{ action.label }}</button>
    </div>
  </Teleport>
</template>
<style scoped>
.icon-btn {
  display: inline-grid; place-items: center; width: 28px; height: 28px; padding: 0;
  border: 1px solid transparent; border-radius: var(--radius-md); background: transparent;
  color: var(--muted-foreground); cursor: pointer;
}
.icon-btn:hover, .icon-btn:focus-visible { background: var(--accent); color: var(--foreground); outline: none; }
.icon-btn:disabled { opacity: 0.5; cursor: not-allowed; }
.row-menu { position:fixed; z-index:30; display:grid; width:min(200px,calc(100vw - 16px)); max-height:calc(100dvh - 16px); overflow:auto; padding:6px; background:var(--popover); color:var(--foreground); border:1px solid var(--border); border-radius:var(--radius-lg); box-shadow:var(--shadow-md); }
.row-menu button { background:transparent; border:0; color:inherit; text-align:left; padding:10px; border-radius:var(--radius-sm); font:inherit; cursor:pointer; }
.row-menu button:hover,.row-menu button:focus-visible { background:var(--accent); outline:2px solid var(--ring); }
.row-menu button.destructive { color:var(--destructive); }
</style>
