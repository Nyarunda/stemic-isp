<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { computed } from 'vue'
import { useRoute } from 'vue-router'
import { actionIcons } from './actionIcons'
export interface Action { key: string; label: string; destructive?: boolean; icon?: string; short?: string }
const props = defineProps<{ actions: Action[]; label: string; disabled?: boolean }>()
const emit = defineEmits<{ select: [key: string] }>()
const route = useRoute()
// When every action has an icon they show as small icon buttons; otherwise as the Actions menu.
const asIcons = computed(() => props.actions.length > 0 && props.actions.every((a) => a.icon && actionIcons[a.icon]))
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
  <span v-if="asIcons" class="icon-row" role="group" :aria-label="label">
    <button v-for="action in actions" :key="action.key" type="button" class="icon-btn" :class="{ destructive: action.destructive }" :data-tip="action.label" :aria-label="action.label" :disabled="disabled" @click="emit('select', action.key)">
      <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" v-html="actionIcons[action.icon as string]" />
    </button>
  </span>
  <button v-else-if="actions.length" ref="trigger" class="btn btn-outline btn-sm" type="button" :aria-label="label" aria-haspopup="menu" :aria-expanded="open" :disabled="disabled" @keydown="keydown" @click="open ? close(true) : show()">Actions <span aria-hidden="true">▾</span></button>
  <Teleport to="body">
    <div v-if="open" ref="menu" class="row-menu" role="menu" :aria-label="label" :style="position" @keydown="keydown">
      <button v-for="action in actions" :key="action.key" type="button" role="menuitem" tabindex="-1" :class="{ destructive: action.destructive }" @click="choose(action.key)">{{ action.label }}</button>
    </div>
  </Teleport>
</template>
<style scoped>
.icon-row { display:inline-flex; flex-wrap:nowrap; gap:4px; }
.icon-btn { position:relative; display:inline-grid; place-items:center; width:28px; height:28px; padding:0; color:var(--primary); background:color-mix(in srgb, var(--primary) 9%, transparent); border:1px solid color-mix(in srgb, var(--primary) 30%, transparent); border-radius:var(--radius-sm); cursor:pointer; }
.icon-btn:hover:not(:disabled), .icon-btn:focus-visible { background:color-mix(in srgb, currentColor 18%, transparent); }
.icon-btn:focus-visible { outline:2px solid var(--ring); outline-offset:1px; }
.icon-btn:disabled { opacity:.5; cursor:not-allowed; }
.icon-btn.destructive { color:var(--destructive); background:color-mix(in srgb, var(--destructive) 9%, transparent); border-color:color-mix(in srgb, var(--destructive) 40%, transparent); }
/* Short tooltip on hover and keyboard focus, saying what the button does. */
.icon-btn::after { content:attr(data-tip); position:absolute; bottom:calc(100% + 6px); right:0; z-index:40; padding:4px 8px; border-radius:var(--radius-sm); background:var(--foreground); color:var(--background); font-size:12px; line-height:16px; white-space:nowrap; pointer-events:none; opacity:0; transition:opacity .12s; }
.icon-btn:hover::after, .icon-btn:focus-visible::after { opacity:1; }
@media (prefers-reduced-motion: reduce) { .icon-btn::after { transition:none; } }
.row-menu { position:fixed; z-index:30; display:grid; width:min(200px,calc(100vw - 16px)); max-height:calc(100dvh - 16px); overflow:auto; padding:6px; background:var(--popover); color:var(--foreground); border:1px solid var(--border); border-radius:var(--radius-lg); box-shadow:var(--shadow-md); }
.row-menu button { background:transparent; border:0; color:inherit; text-align:left; padding:10px; border-radius:var(--radius-sm); font:inherit; cursor:pointer; }
.row-menu button:hover,.row-menu button:focus-visible { background:var(--accent); outline:2px solid var(--ring); }
.row-menu button.destructive { color:var(--destructive); }
</style>
