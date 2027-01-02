<script setup lang="ts">
import CopyPlansDialog from '../components/CopyPlansDialog.vue'
import HotspotChangesDialog from '../components/HotspotChangesDialog.vue'
import RouterHealthDialog from '../components/RouterHealthDialog.vue'
import RouterPreviewDialog from '../components/RouterPreviewDialog.vue'
import RouterScriptDialog from '../components/RouterScriptDialog.vue'
import RouterTunnelDialog from '../components/RouterTunnelDialog.vue'
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, formatTime, type RouterHealth, type RouterHealthStatus, type RouterInventory } from '../api'
import { can, session } from '../session'

// One router, its actions grouped in tabs. Each button opens the same window the router list
// used to open; nothing here contacts the router.
const route = useRoute()
const router = useRouter()
const id = computed(() => String(route.params.id))
const row = ref<RouterInventory | null>(null)
const health = ref<RouterHealth | 'error' | null>(null)
const others = ref<RouterInventory[]>([])
const missing = ref(false)
const loading = ref(true)

const TABS = [
  ['overview', 'Overview'],
  ['setup', 'Setup'],
  ['access', 'Access'],
  ['plans', 'Plans'],
] as const
type Tab = (typeof TABS)[number][0]
const tab = computed<Tab>(() => (TABS.some((t) => t[0] === route.query.tab) ? (route.query.tab as Tab) : 'overview'))
function openTab(t: Tab) { void router.replace({ query: { ...route.query, tab: t } }) }

const dialog = ref<'health' | 'tunnel' | 'scripts' | 'preview' | 'hotspot' | 'plans' | null>(null)
const canManage = computed(() => can('routers.manage'))
const canCredentials = computed(() => canManage.value && can('routers.credentials'))
const canWrites = computed(() => can('routers.writes'))
const canPlans = computed(() => can('plans.manage'))

const HEALTH_LABEL: Record<RouterHealthStatus, { text: string; tone: string }> = {
  healthy: { text: 'Healthy', tone: 'badge-success' },
  degraded: { text: 'Degraded', tone: 'badge-warning' },
  stale: { text: 'Out of date', tone: 'badge-warning' },
  unreachable: { text: 'Unreachable', tone: 'badge-destructive' },
  authentication_failed: { text: 'Login rejected', tone: 'badge-destructive' },
  tls_failed: { text: 'Certificate mismatch', tone: 'badge-destructive' },
  unknown: { text: 'No data yet', tone: 'badge-outline' },
}
const healthView = computed(() => {
  if (row.value?.retired_at) return { text: 'Retired', tone: 'badge-outline', note: '' }
  const h = health.value
  if (h === null) return { text: 'Checking…', tone: 'badge-outline', note: '' }
  if (h === 'error') return { text: 'Health unavailable', tone: 'badge-outline', note: '' }
  const label = HEALTH_LABEL[h.status] ?? HEALTH_LABEL.unknown
  return { ...label, note: h.mock_only ? 'Test data only; no live router is being read yet.' : '' }
})

async function load() {
  loading.value = true
  missing.value = false
  row.value = null
  health.value = null
  try {
    row.value = await api<RouterInventory>('GET', '/routers/' + id.value)
  } catch {
    missing.value = true
    loading.value = false
    return
  }
  loading.value = false
  // Only the stored observation is read; the router itself is not contacted.
  try { health.value = await api<RouterHealth>('GET', '/routers/' + id.value + '/health') } catch { health.value = 'error' }
  if (canPlans.value) {
    try { others.value = await api<RouterInventory[]>('GET', '/routers?limit=50') } catch { others.value = [] }
  }
}
// Edit, credentials and the write switch live on the list page; this sends you there with the right window.
function onList(action: 'edit' | 'credentials' | 'writes') {
  void router.push({ path: '/routers', query: { do: action, id: id.value } })
}
onMounted(load)
watch([id, () => session.me?.active_tenant?.id], () => { void load() })
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>{{ row?.name ?? 'Router' }}</h1>
        <p v-if="row" class="muted">{{ row.site || 'No site' }}<template v-if="row.routeros_major"> · RouterOS {{ row.routeros_major }}</template></p>
      </div>
      <RouterLink to="/routers" class="btn btn-outline">All routers</RouterLink>
    </div>
    <p v-if="missing" class="notice">That router was not found.</p>
    <p v-else-if="loading" class="muted">Loading…</p>
    <template v-else-if="row">
      <div class="tabs" role="tablist" aria-label="Router sections">
        <button v-for="t in TABS" :key="t[0]" type="button" role="tab" class="tab" :class="{ on: tab === t[0] }" :aria-selected="tab === t[0]" @click="openTab(t[0])">{{ t[1] }}</button>
      </div>

      <div v-if="tab === 'overview'" class="card">
        <div class="card-content">
          <dl class="facts">
            <div><dt>Health</dt><dd><span class="badge" :class="healthView.tone">{{ healthView.text }}</span><span v-if="healthView.note" class="muted small"> {{ healthView.note }}</span></dd></div>
            <div><dt>Management address</dt><dd class="mono">{{ row.management_ip }}:{{ row.api_port }}</dd></div>
            <div><dt>Certificate fingerprint</dt><dd class="mono wrap">{{ row.tls_fingerprint }}</dd></div>
            <div><dt>Updated</dt><dd>{{ formatTime(row.updated_at) }}</dd></div>
          </dl>
          <div v-if="!row.retired_at" class="actions">
            <button class="btn btn-outline" type="button" @click="dialog = 'health'">Health details</button>
            <RouterLink to="/network/incidents" class="btn btn-outline">Network incidents</RouterLink>
          </div>
        </div>
      </div>

      <div v-else-if="tab === 'setup'" class="card">
        <div class="card-content stack">
          <p class="muted">Text to paste on the router, and previews of what Stemic would set up. Nothing here changes the router.</p>
          <div v-if="!row.retired_at" class="actions">
            <button v-if="canManage" class="btn btn-outline" type="button" @click="dialog = 'scripts'">Scripts</button>
            <button v-if="canManage" class="btn btn-outline" type="button" @click="dialog = 'preview'">Preview</button>
            <button v-if="canWrites" class="btn btn-outline" type="button" @click="dialog = 'hotspot'">Hotspot</button>
          </div>
        </div>
      </div>

      <div v-else-if="tab === 'access'" class="card">
        <div class="card-content stack">
          <p class="muted">How Stemic reaches this router, and the switch that keeps it from changing anything.</p>
          <div v-if="!row.retired_at" class="actions">
            <button v-if="canCredentials" class="btn btn-outline" type="button" @click="dialog = 'tunnel'">Tunnel</button>
            <button v-if="canManage" class="btn btn-outline" type="button" @click="onList('edit')">Edit details</button>
            <button v-if="canCredentials" class="btn btn-outline" type="button" @click="onList('credentials')">Credentials</button>
            <button v-if="canWrites" class="btn btn-outline" type="button" @click="onList('writes')">Writes switch</button>
          </div>
        </div>
      </div>

      <div v-else class="card">
        <div class="card-content stack">
          <p class="muted">Which sale plans this router offers.</p>
          <div v-if="!row.retired_at" class="actions">
            <button v-if="canPlans" class="btn btn-outline" type="button" @click="dialog = 'plans'">Copy plans from another router</button>
            <RouterLink to="/plans" class="btn btn-outline">Plans and services</RouterLink>
          </div>
        </div>
      </div>
    </template>

    <RouterHealthDialog v-if="dialog === 'health' && row" :router-id="row.id" :router-name="row.name" @close="dialog = null" />
    <RouterTunnelDialog v-if="dialog === 'tunnel' && row" :router-id="row.id" :router-name="row.name" @close="dialog = null" />
    <RouterScriptDialog v-if="dialog === 'scripts' && row" :router-id="row.id" :router-name="row.name" @close="dialog = null" />
    <RouterPreviewDialog v-if="dialog === 'preview' && row" :router-id="row.id" :router-name="row.name" @close="dialog = null" />
    <HotspotChangesDialog v-if="dialog === 'hotspot' && row" :router-id="row.id" :router-name="row.name" @close="dialog = null" />
    <CopyPlansDialog v-if="dialog === 'plans' && row" :target-id="row.id" :target-name="row.name" :routers="others" @close="dialog = null" />
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; }
.stack { display: flex; flex-direction: column; gap: 12px; }
.tabs { display: flex; gap: 4px; border-bottom: 1px solid var(--border); margin-bottom: 12px; }
.tab { background: none; border: 0; padding: 8px 12px; cursor: pointer; font: inherit; color: var(--muted-foreground); border-bottom: 2px solid transparent; }
.tab.on { color: var(--foreground); border-bottom-color: var(--foreground); font-weight: 500; }
.facts { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 12px; margin: 0 0 12px; }
.facts dt { font-size: 12px; color: var(--muted-foreground); }
.facts dd { margin: 2px 0 0; }
.wrap { overflow-wrap: anywhere; }
.small { font-size: 12px; }
</style>
