<script setup lang="ts">
// Header search: menu pages, customers (by name, account number or phone start), tickets and routers.
// It only calls list endpoints the person can already use; results show a name and an account
// number or site, never a phone number or email.
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { api } from '../api'
import { can, session } from '../session'
import NavIcon from './NavIcon.vue'

const props = defineProps<{ pages: { to: string; label: string; section: string; icon: string }[] }>()
const router = useRouter()
type Hit = { key: string; to: string; label: string; hint: string; icon: string; group: string }

const q = ref('')
const open = ref(false)
const active = ref(0)
const input = ref<HTMLInputElement | null>(null)
const root = ref<HTMLElement | null>(null)
const customers = ref<Hit[]>([])
const tickets = ref<Hit[]>([])
const routers = ref<{ id: string; name: string; site: string; retired_at: string | null }[]>([])
let routersFor = ''
let generation = 0
let timer: ReturnType<typeof setTimeout> | undefined

const term = computed(() => q.value.trim().toLowerCase())
const pageHits = computed<Hit[]>(() =>
  term.value.length < 1 ? [] : props.pages.filter((p) => p.label.toLowerCase().includes(term.value) || p.section.toLowerCase().includes(term.value))
    .slice(0, 5).map((p) => ({ key: 'p' + p.to, to: p.to, label: p.label, hint: p.section, icon: p.icon, group: 'Pages' })))
const routerHits = computed<Hit[]>(() =>
  term.value.length < 2 ? [] : routers.value.filter((r) => !r.retired_at && (r.name.toLowerCase().includes(term.value) || r.site.toLowerCase().includes(term.value)))
    .slice(0, 5).map((r) => ({ key: 'r' + r.id, to: '/routers/' + r.id, label: r.name, hint: r.site, icon: 'router', group: 'Routers' })))
const hits = computed<Hit[]>(() => [...customers.value, ...tickets.value, ...routerHits.value, ...pageHits.value])

async function ensureRouters(tenant: string) {
  if (!can('routers.read') || routersFor === tenant) return
  try { routers.value = await api('GET', '/routers'); routersFor = tenant } catch { routers.value = [] }
}
async function run() {
  const mine = ++generation
  const tenant = session.me?.active_tenant?.id ?? ''
  if (term.value.length < 2) { customers.value = []; tickets.value = []; return }
  if (tenant) void ensureRouters(tenant)
  if (tenant && can('tickets.read')) {
    try {
      const page = await api<{ items: { id: string; number: number; subject: string; status: string }[] }>('GET', '/tickets?limit=5&search=' + encodeURIComponent(q.value.trim()))
      if (mine === generation) tickets.value = page.items.map((t) => ({ key: 't' + t.id, to: '/tickets/' + t.id, label: `#${t.number} ${t.subject}`, hint: t.status.replace('_', ' '), icon: 'lifebuoy', group: 'Tickets' }))
    } catch { if (mine === generation) tickets.value = [] }
  } else tickets.value = []
  if (!tenant || !can('customers.read')) { customers.value = []; return }
  try {
    const rows = await api<{ id: string; name: string; account_number: string }[]>('GET', '/customers?limit=5&search=' + encodeURIComponent(q.value.trim()))
    if (mine === generation) customers.value = rows.map((c) => ({ key: 'c' + c.id, to: `/customers/${c.id}/billing`, label: c.name, hint: c.account_number, icon: 'users', group: 'Customers' }))
  } catch { if (mine === generation) customers.value = [] }
}
watch(q, () => { active.value = 0; open.value = true; clearTimeout(timer); timer = setTimeout(() => void run(), 250) })
watch(() => session.me?.active_tenant?.id, () => { customers.value = []; tickets.value = []; routers.value = []; routersFor = ''; q.value = ''; open.value = false })

function go(hit: Hit | undefined) {
  if (!hit) return
  open.value = false; q.value = ''; customers.value = []; tickets.value = []
  void router.push(hit.to)
}
function key(e: KeyboardEvent) {
  if (e.key === 'Escape') { open.value = false; input.value?.blur(); return }
  if (!hits.value.length) return
  if (e.key === 'ArrowDown') { e.preventDefault(); active.value = (active.value + 1) % hits.value.length }
  else if (e.key === 'ArrowUp') { e.preventDefault(); active.value = (active.value - 1 + hits.value.length) % hits.value.length }
  else if (e.key === 'Enter') { e.preventDefault(); go(hits.value[active.value]) }
}
function shortcut(e: KeyboardEvent) {
  const t = e.target as HTMLElement | null
  const typing = !!t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable)
  if ((e.key === 'k' && (e.ctrlKey || e.metaKey)) || (e.key === '/' && !typing)) { e.preventDefault(); input.value?.focus(); input.value?.select() }
}
function outside(e: PointerEvent) { if (e.target instanceof Node && !root.value?.contains(e.target)) open.value = false }
onMounted(() => { document.addEventListener('keydown', shortcut); document.addEventListener('pointerdown', outside) })
onUnmounted(() => { document.removeEventListener('keydown', shortcut); document.removeEventListener('pointerdown', outside); clearTimeout(timer); generation++ })
</script>

<template>
  <div ref="root" class="gsearch">
    <input ref="input" v-model="q" class="input" type="search" placeholder="Search customers, tickets, routers, pages  ( / )" aria-label="Search" autocomplete="off" role="combobox" :aria-expanded="open && term.length > 0" aria-controls="gsearch-list" @focus="open = true" @keydown="key" />
    <ul v-if="open && term.length > 0" id="gsearch-list" class="gresults" role="listbox">
      <li v-if="!hits.length" class="gempty muted">{{ term.length < 2 ? 'Keep typing' : 'Nothing found' }}</li>
      <template v-for="(h, i) in hits" :key="h.key">
        <li v-if="i === 0 || hits[i - 1].group !== h.group" class="ggroup muted" role="presentation">{{ h.group }}</li>
        <li role="option" :aria-selected="i === active" :class="['gitem', { on: i === active }]" @pointerenter="active = i" @pointerdown.prevent="go(h)">
          <NavIcon :name="h.icon" /><span class="glabel">{{ h.label }}</span><span class="muted ghint">{{ h.hint }}</span>
        </li>
      </template>
    </ul>
  </div>
</template>

<style scoped>
.gsearch { position: relative; flex: 0 1 340px; min-width: 140px; }
.gsearch .input { width: 100%; height: 34px; }
.gresults { position: absolute; top: 40px; left: 0; right: 0; z-index: 60; margin: 0; padding: 4px; list-style: none; background: var(--popover, var(--background)); color: var(--foreground); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 8px 24px rgb(0 0 0 / 0.12); max-height: 360px; overflow: auto; }
.ggroup { padding: 6px 8px 2px; font-size: 11px; text-transform: uppercase; letter-spacing: .04em; }
.gempty { padding: 8px; }
.gitem { display: flex; align-items: center; gap: 8px; padding: 6px 8px; border-radius: 6px; cursor: pointer; }
.gitem.on { background: var(--accent, rgb(0 0 0 / 0.06)); }
.glabel { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ghint { font-size: 12px; white-space: nowrap; }
</style>
