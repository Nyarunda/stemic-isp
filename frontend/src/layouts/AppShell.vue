<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { can, canPlatform, loginLabel, logout, selectTenant, session } from '../session'

import { ui, toggleTheme, toggleSound } from '../ui'
import NavIcon from '../components/NavIcon.vue'
import GlobalSearch from '../components/GlobalSearch.vue'
import { api } from '../api'
const router = useRouter()
const route = useRoute()
const menuOpen = ref(false)
const menuRoot = ref<HTMLElement|null>(null)
const menuButton = ref<HTMLButtonElement|null>(null)
function items(){return Array.from(menuRoot.value?.querySelectorAll<HTMLElement>('[role="menuitem"], [role="menuitemcheckbox"]')??[])}
function closeMenu(restore=false){menuOpen.value=false;if(restore)menuButton.value?.focus()}
async function openMenu(last=false){menuOpen.value=true;await nextTick();const list=items();(last?list[list.length-1]:list[0])?.focus()}
function menuKey(event:KeyboardEvent){
  if(event.key==='Escape'){event.preventDefault();closeMenu(true);return}
  if(event.key==='Tab'){closeMenu();return}
  if(!['ArrowDown','ArrowUp','Home','End'].includes(event.key))return
  event.preventDefault()
  if(!menuOpen.value){void openMenu(event.key==='ArrowUp');return}
  const list=items();const index=list.indexOf(document.activeElement as HTMLElement)
  if(list.length)list[event.key==='Home'?0:event.key==='End'?list.length-1:(index+(event.key==='ArrowUp'?-1:1)+list.length)%list.length]?.focus()
}
function outside(event:PointerEvent){if(event.target instanceof Node&&!menuRoot.value?.contains(event.target))closeMenu()}

const SIDEBAR_KEY = 'stemic-sidebar'
const collapsed = ref(false)
function persistSidebar(value: boolean) {
  try { localStorage.setItem(SIDEBAR_KEY, value ? 'collapsed' : 'expanded') } catch { /* preference only */ }
}
// Under 800 px the sidebar is a drawer over the page instead of a column above it.
const narrow = ref(false)
const mobileOpen = ref(false)
let narrowQuery: MediaQueryList | null = null
function syncNarrow() { narrow.value = !!narrowQuery?.matches; if (!narrow.value) mobileOpen.value = false }
function toggleSidebar() {
  if (narrow.value) { mobileOpen.value = !mobileOpen.value; return }
  collapsed.value = !collapsed.value
  persistSidebar(collapsed.value)
}
function drawerKey(event: KeyboardEvent) { if (event.key === 'Escape' && mobileOpen.value) mobileOpen.value = false }

onMounted(() => {
  document.addEventListener('pointerdown', outside)
  document.addEventListener('keydown', drawerKey)
  narrowQuery = window.matchMedia('(max-width: 800px)')
  syncNarrow()
  narrowQuery.addEventListener('change', syncNarrow)
  try { collapsed.value = localStorage.getItem(SIDEBAR_KEY) === 'collapsed' } catch { /* ignore */ }
})
onUnmounted(() => { document.removeEventListener('pointerdown', outside); document.removeEventListener('keydown', drawerKey); narrowQuery?.removeEventListener('change', syncNarrow) })
watch(() => route.fullPath, () => { closeMenu(); mobileOpen.value = false })

const me = computed(() => session.me)
const initials = computed(() =>
  (me.value?.display_name ?? '?')
    .split(/\s+/)
    .map((part) => part[0] ?? '')
    .join('')
    .slice(0, 2)
    .toUpperCase(),
)

interface NavItem { to: string; label: string; show: boolean }
const groups = computed<{ label: string; items: NavItem[] }[]>(() => [
  {
    label: 'Overview',
    items: [
      { to: '/dashboard', label: 'Dashboard', show: !!me.value?.active_tenant || canPlatform('platform.tenants.read') },
      { to: '/readiness', label: 'Go-live checklist', show: can('tenant.manage') },
      { to: '/data-checks', label: 'Data checks', show: can('tenant.manage') },
    ],
  },
  {
    label: 'Customers',
    items: [
      { to: '/customers', label: 'Customers', show: can('customers.read') },
      { to: '/customers?status=no_pass', label: 'No active pass', show: can('customers.read') },
      { to: '/leads', label: 'Leads', show: can('customers.read') },
    ],
  },
  {
    label: 'Billing',
    items: [
      { to: '/mpesa', label: 'M-Pesa receipts', show: can('billing.read') },
      { to: '/mpesa/blocked', label: 'Blocked numbers', show: can('billing.read') },
      { to: '/billing/promises', label: 'Pay later', show: can('billing.read') },
      { to: '/reports/renewals', label: 'Renewals', show: can('billing.read') },
      { to: '/reports/usage', label: 'Data usage', show: can('billing.read') },
      { to: '/billing/compensations', label: 'Outage credits', show: can('billing.read') },
      { to: '/billing/settings', label: 'Billing settings', show: can('billing.read') },
    ],
  },
  {
    label: 'Services',
    items: [
      { to: '/plans', label: 'Plans and services', show: can('plans.read') },
      { to: '/agents', label: 'Agents and vouchers', show: can('vouchers.read') },
      { to: '/portal-settings', label: 'Hotspot portal', show: can('tenant.read') },
    ],
  },
  {
    label: 'Network',
    items: [
      { to: '/routers', label: 'Router inventory', show: can('routers.read') },
      { to: '/remote-access', label: 'Remote access', show: can('routers.read') },
      { to: '/online', label: 'Online now', show: can('customers.read') },
      { to: '/network/incidents', label: 'Network incidents', show: can('routers.read') },
    ],
  },
  {
    label: 'Support',
    items: [
      { to: '/tickets', label: 'Support tickets', show: can('tickets.read') },
      { to: '/support-settings', label: 'Customer support page', show: can('tickets.read') },
      { to: '/sms', label: 'SMS notices', show: can('tenant.read') },
      { to: '/sms/campaigns', label: 'SMS campaigns', show: can('customers.read') },
    ],
  },
  {
    label: 'Finance',
    items: [
      { to: '/reports/billing', label: 'Reports', show: can('billing.read') },
      { to: '/expenses', label: 'Expenses', show: can('journal.read') },
      { to: '/journal', label: 'Journal', show: can('journal.read') },
    ],
  },
  {
    label: 'Administration',
    items: [
      { to: '/users', label: 'Staff and roles', show: can('users.read') },
      { to: '/inventory', label: 'Inventory', show: can('inventory.read') },
      { to: '/audit', label: 'Audit log', show: can('audit.read') },
      { to: '/secrets', label: 'Credentials', show: can('secrets.manage') },
      { to: '/mpesa/settings', label: 'M-Pesa settings', show: can('tenant.manage') },
    ],
  },
  {
    label: 'Platform',
    items: [
      { to: '/platform/health', label: 'Platform health', show: canPlatform('platform.tenants.read') },
      { to: '/platform/tenants', label: 'ISP organisations', show: canPlatform('platform.tenants.read') },
      { to: '/platform/team', label: 'Team roster', show: canPlatform('platform.tenants.read') },
      { to: '/platform/staff', label: 'Support team', show: canPlatform('platform.staff.manage') },
    ],
  },
])

// Sections can be folded. The choice is remembered on this device only, and the section holding
// the page you are on is always open.
const FOLD_KEY = 'stemic-nav-folded'
function readFolded(): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem(FOLD_KEY) ?? '[]')
    return Array.isArray(raw) ? raw.filter((x): x is string => typeof x === 'string') : []
  } catch { return [] }
}
const folded = ref<string[]>(readFolded())
function toggleGroup(label: string) {
  folded.value = folded.value.includes(label) ? folded.value.filter((x) => x !== label) : [...folded.value, label]
  try { localStorage.setItem(FOLD_KEY, JSON.stringify(folded.value)) } catch { /* preference only */ }
}

const ICON: Record<string, string> = {
  '/dashboard': 'home', '/readiness': 'check', '/data-checks': 'shield',
  '/customers': 'users', '/customers?status=no_pass': 'userx', '/leads': 'target',
  '/mpesa': 'wallet', '/mpesa/blocked': 'ban', '/billing/promises': 'clock', '/reports/renewals': 'refresh',
  '/reports/usage': 'chart', '/billing/compensations': 'gift', '/billing/settings': 'sliders',
  '/plans': 'layers', '/agents': 'ticket', '/portal-settings': 'globe',
  '/routers': 'router', '/remote-access': 'link', '/online': 'activity', '/network/incidents': 'alert',
  '/tickets': 'lifebuoy', '/support-settings': 'globe', '/sms': 'message', '/sms/campaigns': 'megaphone',
  '/reports/billing': 'file', '/expenses': 'receipt', '/journal': 'book',
  '/users': 'users', '/inventory': 'box', '/audit': 'list', '/secrets': 'lock', '/mpesa/settings': 'card',
  '/platform/health': 'activity', '/platform/tenants': 'building', '/platform/team': 'users', '/platform/staff': 'shield',
}

// Counts that need a person, taken from the dashboard summary the API already builds for this role.
// Practice (sandbox) M-Pesa items are not counted here; they are labelled on the dashboard instead.
const counts = ref<Record<string, number>>({})
const unassigned = ref(0)
// The bell: the same counts, in words, each linking to where it is handled.
const bellOpen = ref(false)
const bellItems = computed(() => [
  { to: '/tickets', text: plural(counts.value['/tickets'] ?? 0, 'ticket is', 'tickets are') + ' past their response or resolution time' },
  { to: '/tickets', text: plural(unassigned.value, 'ticket has', 'tickets have') + ' no one assigned' },
  { to: '/network/incidents', text: plural(counts.value['/network/incidents'] ?? 0, 'router has', 'routers have') + ' an open incident' },
  { to: '/mpesa', text: plural(counts.value['/mpesa'] ?? 0, 'real-money payment needs', 'real-money payments need') + ' a person' },
].filter((i) => !i.text.startsWith('0 ')))
const bellTotal = computed(() => (counts.value['/tickets'] ?? 0) + unassigned.value + (counts.value['/network/incidents'] ?? 0) + (counts.value['/mpesa'] ?? 0))
function plural(n: number, one: string, many: string) { return `${n} ${n === 1 ? one : many}` }
function bellGo(to: string) { bellOpen.value = false; void router.push(to) }
async function loadCounts() {
  if (!me.value?.active_tenant) { counts.value = {}; return }
  try {
    const s = await api<{
      tickets?: { late: number; unassigned?: number }; routers?: { with_incidents?: number }
      mpesa?: { unmatched_live: number; awaiting_live: number }
    }>('GET', '/dashboard/summary')
    counts.value = {
      '/tickets': s.tickets?.late ?? 0,
      '/network/incidents': s.routers?.with_incidents ?? 0,
      '/mpesa': (s.mpesa?.unmatched_live ?? 0) + (s.mpesa?.awaiting_live ?? 0),
    }
    unassigned.value = s.tickets?.unassigned ?? 0
  } catch { counts.value = {}; unassigned.value = 0 }
}
let countTimer: ReturnType<typeof setInterval> | undefined
onMounted(() => { void loadCounts(); countTimer = setInterval(() => { void loadCounts() }, 60_000) })
onUnmounted(() => { if (countTimer) clearInterval(countTimer) })
watch(() => me.value?.active_tenant?.id, () => { void loadCounts() })

// The menu entry for the page you are on, including its sub-pages (a customer's billing,
// one ISP's page): the longest matching address wins, so /sms/campaigns does not also light up /sms.
const activeTo = computed(() => {
  const path = route.path
  const withFilter = path === '/customers' && route.query.status === 'no_pass' ? '/customers?status=no_pass' : path
  let best = ''
  for (const group of groups.value) {
    for (const item of group.items) {
      if (!item.show || item.to.length <= best.length) continue
      // An entry with a filter only lights up for that filter; the others match their address and sub-pages.
      const hit = item.to.includes('?') ? withFilter === item.to : path === item.to || path.startsWith(item.to + '/')
      if (hit) best = item.to
    }
  }
  return best
})

function isOpen(group: { label: string; items: NavItem[] }) {
  return !folded.value.includes(group.label) || group.items.some((i) => i.show && i.to === activeTo.value)
}

// Every page the person can see, for the header search.
const searchPages = computed(() => groups.value.flatMap((g) => g.items.filter((i) => i.show).map((i) => ({ to: i.to, label: i.label, section: g.label, icon: ICON[i.to] ?? 'dot' }))))

// "+ New" menu: only things this person is allowed to create; each opens the page's own form.
const createOpen = ref(false)
const createItems = computed(() => [
  { label: 'Customer', to: '/customers?create=1', show: can('customers.manage') },
  { label: 'Support ticket', to: '/tickets?create=1', show: can('tickets.manage') },
  { label: 'Router', to: '/routers?do=register', show: can('routers.credentials') && can('routers.manage') },
].filter((i) => i.show))
function create(to: string) { createOpen.value = false; void router.push(to) }

// "Section / Page" for the header, taken from the menu entry that is lit.
const crumbs = computed(() => {
  for (const group of groups.value) {
    const item = group.items.find((i) => i.show && i.to === activeTo.value)
    if (item) return [group.label, item.label]
  }
  return []
})

async function switchTenant(event: Event) {
  const id = (event.target as HTMLSelectElement).value
  if (id) {
    await selectTenant(id)
    await router.push('/dashboard')
  }
}

async function signOut() {
  await logout()
  await router.push('/login')
}
</script>

<template>
  <div class="shell" :data-collapsed="collapsed">
    <div v-if="narrow && mobileOpen" class="backdrop" aria-hidden="true" @click="mobileOpen = false" />
    <aside class="sidebar" :class="{ collapsed: collapsed && !narrow, open: mobileOpen }" :inert="narrow && !mobileOpen">
      <div class="sidebar-header">
        <div class="brand"><span class="mark">S</span><span class="brand-text">Stemic ISP</span></div>
        <select
          v-if="me && me.memberships.length > 1 && !collapsed"
          class="input input-sm"
          :value="me.active_tenant?.id ?? ''"
          aria-label="Active ISP"
          @change="switchTenant"
        >
          <option value="" disabled>Choose an ISP</option>
          <option v-for="m in me.memberships" :key="m.tenant_id" :value="m.tenant_id">{{ m.name }}</option>
        </select>
        <div v-else-if="me?.active_tenant && !collapsed" class="tenant-name">{{ me.active_tenant.name }}</div>
      </div>
      <nav class="sidebar-content">
        <template v-for="group in groups" :key="group.label">
          <div v-if="group.items.some((i) => i.show)" class="group">
            <button v-if="!collapsed || narrow" type="button" class="group-label group-toggle" :aria-expanded="isOpen(group)" @click="toggleGroup(group.label)">
              <span>{{ group.label }}</span><span class="chev" aria-hidden="true">{{ isOpen(group) ? '▾' : '▸' }}</span>
            </button>
            <div v-else class="group-label">·</div>
            <template v-for="item in isOpen(group) || (collapsed && !narrow) ? group.items : []" :key="item.to">
              <RouterLink v-if="item.show" :to="item.to" class="menu-item" :class="{ active: item.to === activeTo }" :aria-current="item.to === activeTo ? 'page' : undefined" :title="item.label">
                <NavIcon class="menu-icon" :name="ICON[item.to] ?? 'dot'" />
                <span class="menu-label">{{ item.label }}</span>
                <span v-if="counts[item.to]" class="count" :aria-label="counts[item.to] + ' need attention'">{{ counts[item.to] }}</span>
              </RouterLink>
            </template>
          </div>
        </template>
      </nav>
    </aside>
    <div class="inset">
      <header class="header">
        <button class="btn btn-ghost sidebar-toggle" type="button" aria-label="Toggle sidebar" :aria-expanded="narrow ? mobileOpen : !collapsed" :title="narrow ? 'Menu' : collapsed ? 'Expand sidebar' : 'Collapse sidebar'" @click="toggleSidebar">
          <NavIcon :name="narrow ? 'menu' : collapsed ? 'chevronright' : 'chevronleft'" />
        </button>
        <nav v-if="crumbs.length" class="crumbs" aria-label="Breadcrumb">
          <span class="muted">{{ crumbs[0] }}</span><span class="muted" aria-hidden="true">/</span><strong>{{ crumbs[1] }}</strong>
        </nav>
        <GlobalSearch v-if="me?.active_tenant" :pages="searchPages" />
        <span class="muted header-login">{{ loginLabel(me) }}</span>
        <span class="spacer" />
        <div v-if="me?.active_tenant" class="create" @keydown.esc="bellOpen = false" @focusout="(e: FocusEvent) => { if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node)) bellOpen = false }">
          <button class="btn btn-ghost icon-btn bell" type="button" aria-haspopup="menu" :aria-expanded="bellOpen" :aria-label="bellTotal ? bellTotal + ' things need attention' : 'Nothing needs attention'" title="Needs attention" @click="bellOpen = !bellOpen">
            <NavIcon name="bell" /><span v-if="bellTotal" class="bell-dot" aria-hidden="true">{{ bellTotal > 99 ? '99+' : bellTotal }}</span>
          </button>
          <div v-if="bellOpen" class="create-menu bell-menu" role="menu">
            <p v-if="!bellItems.length" class="muted bell-empty">Nothing needs a person right now.</p>
            <button v-for="b in bellItems" :key="b.text" class="create-item" type="button" role="menuitem" @click="bellGo(b.to)">{{ b.text }}</button>
          </div>
        </div>
        <div v-if="createItems.length && me?.active_tenant" class="create" @keydown.esc="createOpen = false" @focusout="(e: FocusEvent) => { if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node)) createOpen = false }">
          <button class="btn" type="button" aria-haspopup="menu" :aria-expanded="createOpen" @click="createOpen = !createOpen">+ New</button>
          <div v-if="createOpen" class="create-menu" role="menu">
            <button v-for="c in createItems" :key="c.to" class="create-item" type="button" role="menuitem" @click="create(c.to)">{{ c.label }}</button>
          </div>
        </div>
        <button class="btn btn-ghost icon-btn" type="button" :aria-label="ui.theme === 'dark' ? 'Switch to light mode' : 'Switch to dark mode'" :title="ui.theme === 'dark' ? 'Light mode' : 'Dark mode'" @click="toggleTheme">
          <NavIcon :name="ui.theme === 'dark' ? 'sun' : 'moon'" />
        </button>
        <div ref="menuRoot" class="account-menu" @keydown="menuKey">
          <button ref="menuButton" class="btn btn-outline account-button" type="button" aria-haspopup="menu" :aria-expanded="menuOpen" aria-controls="account-menu" @click="menuOpen ? closeMenu(true) : openMenu()">
            <span class="avatar">{{ initials }}</span><span class="account-label"><strong>{{ me?.display_name }}</strong><small>{{ me?.active_tenant?.name ?? 'Platform' }} · {{ me?.active_tenant?.role ?? 'platform staff' }}</small></span><span aria-hidden="true">▾</span>
          </button>
          <div v-if="menuOpen" id="account-menu" class="account-popover" role="menu" aria-label="Account">
            <RouterLink role="menuitem" tabindex="-1" to="/profile">Profile and sign-in</RouterLink>
            <RouterLink role="menuitem" tabindex="-1" to="/invite">Accept invitation</RouterLink>
            <span class="muted menu-status">Two-step sign-in: {{ me?.mfa_enabled ? 'on' : 'off' }}</span>
            <RouterLink v-if="!me?.mfa_enabled" role="menuitem" tabindex="-1" to="/profile">Set up two-step sign-in</RouterLink>
            <button role="menuitemcheckbox" :aria-checked="ui.theme === 'dark'" tabindex="-1" type="button" @click="toggleTheme">{{ ui.theme === 'dark' ? '✓' : '○' }} Dark mode</button>
            <button role="menuitemcheckbox" :aria-checked="ui.sound" tabindex="-1" type="button" @click="toggleSound">{{ ui.sound ? '✓' : '○' }} Sound</button>
            <hr /><button role="menuitem" tabindex="-1" type="button" @click="signOut">Sign out</button>
          </div>
        </div>
      </header>
      <main class="content">
        <RouterView />
      </main>
    </div>
  </div>
</template>

<style scoped>
.shell { display: flex; min-height: 100vh; }
.sidebar {
  width: var(--sidebar-width); flex: none; background: var(--sidebar); color: var(--sidebar-foreground);
  border-right: 1px solid var(--sidebar-border); display: flex; flex-direction: column;
  position: sticky; top: 0; height: 100vh; overflow: hidden;
  transition: width 200ms var(--ease);
}
.sidebar.collapsed { width: 56px; }
.sidebar-header { padding: 8px; display: flex; flex-direction: column; gap: 8px; }
.brand { display: flex; align-items: center; gap: 8px; height: 32px; padding: 0 8px; font-weight: 600; min-width: 0; }
.brand-text { white-space: nowrap; overflow: hidden; transition: opacity 150ms var(--ease); }
.sidebar.collapsed .brand-text,
.sidebar.collapsed .tenant-name,
.sidebar.collapsed .menu-label { opacity: 0; width: 0; overflow: hidden; }
.mark {
  width: 24px; height: 24px; border-radius: var(--radius-sm); display: grid; place-items: center; flex: none;
  background: var(--sidebar-primary); color: var(--sidebar-primary-foreground); font-size: 12px;
}
.tenant-name { padding: 0 8px; color: var(--muted-foreground); white-space: nowrap; overflow: hidden; transition: opacity 150ms var(--ease); }
.sidebar-content { flex: 1; overflow-y: auto; overflow-x: hidden; padding: 0 8px; }
.group { padding: 8px 0; }
.group-label {
  height: 32px; display: flex; align-items: center; padding: 0 8px; font-size: 12px; line-height: 16px;
  font-weight: 500; color: color-mix(in srgb, var(--sidebar-foreground) 70%, transparent);
  white-space: nowrap; overflow: hidden;
}
.menu-item {
  display: flex; align-items: center; gap: 8px; height: 32px; padding: 0 8px; border-radius: var(--radius-md);
  text-decoration: none; transition: background 0.15s var(--ease); min-width: 0;
}
.menu-icon { color: var(--muted-foreground); }
.menu-item.active .menu-icon { color: var(--brand); }
.menu-item.active { color: var(--foreground); }
.count { margin-left: auto; min-width: 18px; height: 18px; padding: 0 5px; border-radius: 9px; background: var(--brand); color: #fff; font-size: 11px; font-weight: 600; line-height: 18px; text-align: center; }
.sidebar.collapsed .count { position: absolute; top: 2px; right: 2px; min-width: 14px; height: 14px; line-height: 14px; font-size: 10px; padding: 0 3px; }
.sidebar.collapsed .menu-item { position: relative; justify-content: center; }
.sidebar.collapsed .menu-label { display: none; }
.create { position: relative; }
.create-menu { position: absolute; right: 0; top: 40px; z-index: 60; min-width: 160px; padding: 4px; background: var(--popover, var(--background)); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 8px 24px rgb(0 0 0 / 0.12); display: flex; flex-direction: column; }
.bell { position: relative; }
.bell-dot { position: absolute; top: 2px; right: 2px; min-width: 16px; height: 16px; padding: 0 4px; border-radius: 8px; background: var(--brand); color: #fff; font-size: 10px; font-weight: 600; line-height: 16px; text-align: center; }
.bell-menu { min-width: 280px; }
.bell-empty { margin: 0; padding: 8px 10px; }
.create-item { text-align: left; padding: 7px 10px; border: 0; background: none; color: inherit; border-radius: 6px; cursor: pointer; font: inherit; }
.create-item:hover, .create-item:focus-visible { background: var(--accent, rgb(0 0 0 / 0.06)); }
.crumbs { display: flex; align-items: center; gap: 6px; font-size: 14px; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.icon-btn { width: 36px; height: 36px; padding: 0; display: inline-flex; align-items: center; justify-content: center; }
.menu-item { padding-left: 12px; }
.menu-item.active { box-shadow: inset 2px 0 0 var(--brand); }
.sidebar-content { scrollbar-width: thin; scrollbar-color: color-mix(in srgb, var(--sidebar-foreground) 25%, transparent) transparent; }
.group-toggle { width: 100%; justify-content: space-between; background: none; border: 0; cursor: pointer; font: inherit; font-size: 12px; font-weight: 500; text-align: left; }
.group-toggle:hover { color: var(--sidebar-foreground); }
.chev { font-size: 10px; }
.group + .group { border-top: 1px solid var(--sidebar-border); }
.menu-label { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; transition: opacity 150ms var(--ease); }
.menu-item:hover { background: var(--sidebar-accent); }
.menu-item.active { background: var(--sidebar-accent); font-weight: 500; }
.sidebar-footer { padding: 8px; border-top: 1px solid var(--sidebar-border); }
.user { display: flex; align-items: center; gap: 8px; padding: 8px; }
.avatar {
  width: 32px; height: 32px; border-radius: var(--radius-lg); background: var(--muted);
  display: grid; place-items: center; font-weight: 500; font-size: 12px; flex: none;
}
.user-text { min-width: 0; }
.inset { flex: 1; min-width: 0; display: flex; flex-direction: column; transition: margin 200ms var(--ease); }
.header {
  height: var(--header-height); display: flex; align-items: center; gap: 8px; padding: 0 16px;
  border-bottom: 1px solid var(--border); position: sticky; top: 0; z-index: 1;
  background: color-mix(in srgb, var(--background) 50%, transparent); backdrop-filter: blur(8px);
}
.sidebar-toggle { width: 32px; padding: 0; flex: none; }
.spacer { flex: 1; }
.content { padding: 16px 20px; max-width: 1200px; width: 100%; margin: 0 auto; }
@media (max-width: 800px) {
  .sidebar { position: fixed; top: 0; left: 0; bottom: 0; width: min(280px, 85vw); height: 100dvh; z-index: 60; transform: translateX(-100%); transition: transform 200ms var(--ease); box-shadow: var(--shadow-md); }
  .sidebar.open { transform: none; }
  .backdrop { position: fixed; inset: 0; z-index: 55; background: rgb(0 0 0 / .4); }
  .inset { width: 100%; }
  .sidebar.collapsed .brand-text,
  .sidebar.collapsed .tenant-name,
  .sidebar.collapsed .menu-label { opacity: 1; width: auto; }
  .content { padding: 16px; }
}
.account-menu{position:relative;min-width:0}.account-button{height:auto;min-height:40px;padding:4px 8px;max-width:100%}.account-label{display:grid;text-align:left;min-width:0}.account-label strong,.account-label small{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:220px}.account-label small{color:var(--muted-foreground);font-size:11px}.account-popover{position:absolute;right:0;top:calc(100% + 8px);width:min(280px,calc(100vw - 32px));display:grid;padding:6px;background:var(--popover);border:1px solid var(--border);border-radius:var(--radius-lg);box-shadow:var(--shadow-md);z-index:4}.account-popover :is([role=menuitem],[role=menuitemcheckbox]){border:0;background:transparent;color:var(--foreground);padding:10px;text-align:left;text-decoration:none;font:inherit;border-radius:var(--radius-sm);cursor:pointer}.account-popover :is([role=menuitem],[role=menuitemcheckbox]):hover,.account-popover :is([role=menuitem],[role=menuitemcheckbox]):focus{background:var(--accent);outline:2px solid var(--ring)}.menu-status{padding:8px 10px}.account-popover hr{width:100%;border:0;border-top:1px solid var(--border)}.header{min-height:56px;height:auto}.avatar{color:var(--foreground)}@media(max-width:600px){.header-login{display:none}.account-label strong,.account-label small{max-width:190px}.content{padding:12px}}
@media (prefers-reduced-motion: reduce) {
  .sidebar, .inset, .brand-text, .tenant-name, .menu-label { transition: none; }
}
</style>
