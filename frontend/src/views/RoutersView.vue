<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import HotspotChangesDialog from '../components/HotspotChangesDialog.vue'
import CopyPlansDialog from '../components/CopyPlansDialog.vue'
import RouterHealthDialog from '../components/RouterHealthDialog.vue'
import RouterPreviewDialog from '../components/RouterPreviewDialog.vue'
import RouterScriptDialog from '../components/RouterScriptDialog.vue'
import RouterTunnelDialog from '../components/RouterTunnelDialog.vue'
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { api, formatTime, type RouterHealth, type RouterHealthStatus, type RouterInventory } from '../api'
import { can, session } from '../session'
import { notify } from '../ui'

const rows = ref<RouterInventory[]>([])
const find = ref('')
// Summary cards double as filters. Counts come from the stored health already loaded; no router is contacted.
type Bucket = 'all' | 'ok' | 'attention' | 'nodata'
const bucket = ref<Bucket>('all')
function bucketOf(r: RouterInventory): Bucket | 'retired' {
  if (r.retired_at) return 'retired'
  const value = health[r.id]
  if (value === undefined || value === 'error' || value.status === 'unknown') return 'nodata'
  return value.status === 'healthy' ? 'ok' : 'attention'
}
const counts = computed(() => {
  const c = { all: 0, ok: 0, attention: 0, nodata: 0 }
  for (const r of rows.value) {
    const b = bucketOf(r)
    if (b === 'retired') continue
    c.all++
    c[b]++
  }
  return c
})
const shownRows = computed(() => {
  const q = find.value.trim().toLowerCase()
  const byText = q ? rows.value.filter((r) => [r.name, r.site, r.management_ip].some((v) => v?.toLowerCase().includes(q))) : rows.value
  return bucket.value === 'all' ? byText : byText.filter((r) => bucketOf(r) === bucket.value)
})
const next = ref<string | null>(null)
const busy = ref(false)
const loading = ref(false)
const error = ref('')
const notice = ref('')
const mode = ref<'register' | 'edit' | 'credentials' | null>(null)
const selected = ref<RouterInventory | null>(null)
const metadata = reactive({ name: '', site: '' })
const connection = reactive({
  management_ip: '', api_port: 8729, tls_fingerprint: '', username: '', password: '',
})
const health = reactive<Record<string, RouterHealth | 'error'>>({})
const HEALTH_LABEL: Record<RouterHealthStatus, { text: string; tone: string }> = {
  healthy: { text: 'Healthy', tone: 'badge-success' },
  degraded: { text: 'Degraded', tone: 'badge-warning' },
  stale: { text: 'Out of date', tone: 'badge-warning' },
  unreachable: { text: 'Unreachable', tone: 'badge-destructive' },
  authentication_failed: { text: 'Login rejected', tone: 'badge-destructive' },
  tls_failed: { text: 'Certificate mismatch', tone: 'badge-destructive' },
  unknown: { text: 'No data yet', tone: 'badge-outline' },
}
const canManage = computed(() => can('routers.manage'))
const canCredentials = computed(() => canManage.value && can('routers.credentials'))
let generation = 0

// Reads only the stored observation for each active router, a few at a time.
// It never contacts a router, and a failure shows as "Health unavailable".
// Routers with an open network incident get a badge linking to the incidents page.
const incidentRouters = ref<Set<string>>(new Set())
async function loadIncidents() {
  try {
    const page = await api<{ items: { router_id: string }[] }>('GET', '/network/incidents?state=open&limit=200')
    incidentRouters.value = new Set(page.items.map((i) => i.router_id))
  } catch {
    incidentRouters.value = new Set()
  }
}
async function loadHealth(list: RouterInventory[], current: number) {
  const queue = list.filter((row) => !row.retired_at && !(row.id in health))
  async function worker() {
    for (let row = queue.shift(); row; row = queue.shift()) {
      let value: RouterHealth | 'error'
      try {
        value = await api<RouterHealth>('GET', '/routers/' + row.id + '/health')
      } catch {
        value = 'error'
      }
      if (generation !== current) return
      health[row.id] = value
    }
  }
  await Promise.all([worker(), worker(), worker(), worker()])
}
function healthView(row: RouterInventory): { text: string; tone: string; note: string } {
  if (row.retired_at) return { text: 'Retired', tone: 'badge-outline', note: '' }
  const value = health[row.id]
  if (value === undefined) return { text: 'Checking…', tone: 'badge-outline', note: '' }
  if (value === 'error') return { text: 'Health unavailable', tone: 'badge-outline', note: '' }
  const label = HEALTH_LABEL[value.status] ?? HEALTH_LABEL.unknown
  const notes: string[] = []
  if (value.mock_only) notes.push('Test data only; no live router is being read yet.')
  if (value.polling_slowed) notes.push('Checks are slowed' + (value.polling_slow_reason ? ': ' + value.polling_slow_reason : '.'))
  return { ...label, note: notes.join(' ') }
}

// Live checks that mirror the server's rules; the server still decides.
const fpDigits = computed(() => connection.tls_fingerprint.replace(/[: ]/g, ''))
const fpCount = computed(() => (/^[0-9a-fA-F]*$/.test(fpDigits.value) ? fpDigits.value.length : 0))
const fpOk = computed(() => /^[0-9a-fA-F]{64}$/.test(fpDigits.value))
const ipOk = computed(() => {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(connection.management_ip.trim())
  if (!m) return false
  const [a, b, c, d] = m.slice(1).map(Number) as [number, number, number, number]
  if ([a, b, c, d].some((n) => n > 255)) return false
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 100 && b >= 64 && b <= 127)
})
const formOk = computed(() => {
  if (!mode.value) return false
  const identity = mode.value === 'credentials' || metadata.name.trim().length > 0
  if (mode.value === 'edit') return identity
  return identity && ipOk.value && fpOk.value && connection.api_port >= 1 && connection.api_port <= 65535
    && connection.username.trim().length > 0 && connection.password.length > 0
})
function clearForm() {
  mode.value = null
  selected.value = null
  Object.assign(metadata, { name: '', site: '' })
  Object.assign(connection, {
    management_ip: '', api_port: 8729, tls_fingerprint: '', username: '', password: '',
  })
}
async function load(append = false) {
  const current = ++generation
  loading.value = true
  error.value = ''
  if (!append) {
    rows.value = []
    next.value = null
    for (const key of Object.keys(health)) delete health[key]
  }
  try {
    const query = append && next.value ? '&after=' + encodeURIComponent(next.value) : ''
    const result = await api<RouterInventory[]>('GET', '/routers?limit=50' + query)
    if (generation !== current) return
    rows.value = append ? [...rows.value, ...result] : result
    next.value = result.length === 50 ? result[result.length - 1]!.id : null
    void loadHealth(result, current)
    if (!append) void loadIncidents()
  } catch (e) {
    if (generation === current) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    if (generation === current) loading.value = false
  }
}
function openForm(action: 'register' | 'edit' | 'credentials', row?: RouterInventory) {
  clearForm()
  mode.value = action
  selected.value = row ?? null
  if (row) {
    Object.assign(metadata, { name: row.name, site: row.site })
    Object.assign(connection, {
      management_ip: row.management_ip, api_port: row.api_port, tls_fingerprint: row.tls_fingerprint,
    })
  }
}
async function save() {
  if (!mode.value || busy.value) return
  const current = generation
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    if (mode.value === 'register') {
      await api<RouterInventory>('POST', '/routers', { metadata: { ...metadata }, connection: { ...connection } })
    } else if (selected.value && mode.value === 'edit') {
      await api<RouterInventory>('PATCH', '/routers/' + selected.value.id, {
        revision: selected.value.revision, metadata: { ...metadata },
      })
    } else if (selected.value && mode.value === 'credentials') {
      await api<RouterInventory>('PUT', '/routers/' + selected.value.id + '/credentials', {
        revision: selected.value.revision, connection: { ...connection },
      })
    }
    if (session.me?.active_tenant?.id !== tenantId || current !== generation) return
    clearForm()
    notice.value = 'Inventory saved. No connection to the router was made.'
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    connection.password = ''
    busy.value = false
  }
}
async function retire(row: RouterInventory) {
  if (busy.value || !window.confirm('Retire ' + row.name + '? This changes inventory only; no router configuration is modified.')) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    await api<RouterInventory>('POST', '/routers/' + row.id + '/retire', { revision: row.revision })
    if (session.me?.active_tenant?.id === tenantId) {
      notice.value = 'Router retired in inventory.'
      await load()
    }
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
// The router write switch. Nothing writes to a router yet; this is the gate every future write must pass.
type WriteState = { router_enabled: boolean; server_enabled: boolean; allowed: boolean }
const canWrites = computed(() => can('routers.writes'))
const writes = ref<{ row: RouterInventory; state: WriteState } | null>(null)
const hotspot = ref<RouterInventory | null>(null)
const healthTools = ref<RouterInventory | null>(null)
const scripts = ref<RouterInventory | null>(null)
const preview = ref<RouterInventory | null>(null)
const tunnel = ref<RouterInventory | null>(null)
const copyPlans = ref<RouterInventory | null>(null)
const canPlans = computed(() => can('plans.manage'))
async function openWrites(row: RouterInventory) {
  if (busy.value) return
  busy.value = true
  try {
    writes.value = { row, state: await api<WriteState>('GET', '/routers/' + row.id + '/writes') }
  } catch {
    notify('error', 'failed')
  } finally {
    busy.value = false
  }
}
async function setWrites(enabled: boolean) {
  if (busy.value || !writes.value) return
  busy.value = true
  try {
    writes.value.state = await api<WriteState>('PUT', '/routers/' + writes.value.row.id + '/writes', { enabled })
    notify('success', 'updated')
  } catch {
    notify('error', 'failed')
  } finally {
    busy.value = false
  }
}
onMounted(() => load())
watch(() => session.me?.active_tenant?.id, () => { clearForm(); notice.value = ''; void load() })
onUnmounted(() => { generation++; clearForm() })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Router inventory</h1>
        <p class="description">Register MikroTik management endpoints and encrypted credentials. The connection column shows the latest stored health reading. Nothing here connects to a router or changes one.</p>
      </div>
      <button v-if="canCredentials" class="btn" type="button" :disabled="busy" @click="openForm('register')">Register router</button>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error && !mode" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="mode" wide :title="mode === 'register' ? 'Register router' : mode === 'edit' ? 'Edit inventory' : 'Replace connection and credentials'" :busy="busy" @close="clearForm">
    <form class="dialog-form" aria-label="Router" @submit.prevent="save">
      <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
      <p class="callout span-2">Use a dedicated, least-privilege API user and a certificate fingerprint obtained through a trusted channel. Never use an internet-facing management endpoint.</p>
      <template v-if="mode !== 'credentials'">
        <h3 class="section span-2">Identity</h3>
        <div class="field"><label for="router-name">Router name</label><input id="router-name" v-model="metadata.name" class="input" maxlength="100" required /></div>
        <div class="field"><label for="router-site">Site / location</label><input id="router-site" v-model="metadata.site" class="input" maxlength="100" /></div>
      </template>
      <template v-if="mode !== 'edit'">
        <h3 class="section span-2">Endpoint</h3>
        <div class="field"><label for="router-ip">Private management IPv4</label><input id="router-ip" v-model="connection.management_ip" class="input mono" placeholder="10.20.0.2" required />
          <p class="hint">Reachable only from the Stemic server. Private ranges (10.x, 172.16 to 31.x, 192.168.x) or shared 100.64 to 100.127.</p>
          <p v-if="connection.management_ip && !ipOk" class="hint bad">Not a private or shared IPv4 address.</p></div>
        <div class="field"><label for="router-port">API-SSL port</label><input id="router-port" v-model.number="connection.api_port" class="input" type="number" min="1" max="65535" required /></div>
        <div class="field span-2"><label for="router-pin">Certificate SHA-256 fingerprint</label><input id="router-pin" v-model="connection.tls_fingerprint" class="input mono" maxlength="128" required />
          <p class="hint">64 hex characters; colons or spaces are fine and are removed when saved. Get it from the router itself, not from the network.</p>
          <p v-if="connection.tls_fingerprint" class="hint" :class="fpOk ? 'good' : 'bad'">{{ fpOk ? 'Looks valid (64 hex characters).' : 'Not valid yet: ' + fpCount + ' of 64 hex characters.' }}</p></div>
        <h3 class="section span-2">Credentials</h3>
        <div class="field"><label for="router-user">API username</label><input id="router-user" v-model="connection.username" class="input" maxlength="128" autocomplete="off" required />
          <p class="hint">A dedicated API user with only the rights Stemic needs.</p></div>
        <div class="field"><label for="router-password">API password (write-only)</label><input id="router-password" v-model="connection.password" class="input" type="password" maxlength="1024" autocomplete="new-password" required />
          <p class="hint">Stored encrypted and never shown again.</p></div>
        <p class="callout span-2">Credential changes require two-step sign-in. Changing the endpoint or certificate requires entering fresh credentials.</p>
      </template>
      <div class="dialog-actions span-2">
        <button class="btn" type="submit" :disabled="busy || !formOk">{{ busy ? 'Saving…' : mode === 'register' ? 'Register' : 'Save' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="clearForm">Cancel</button>
      </div>
    </form>
    </AppDialog>

    <AppDialog v-if="writes" :title="'Router writes: ' + writes.row.name" :busy="busy" @close="writes = null">
      <div class="stack">
        <p>Stemic does not write changes to routers yet. This switch decides whether it may, once that exists. It is off unless you turn it on, and nothing happens unless the server-wide switch is also on.</p>
        <p>This router: <span class="badge" :class="writes.state.router_enabled ? 'badge-warning' : 'badge-outline'">{{ writes.state.router_enabled ? 'On' : 'Off' }}</span>
          Server-wide: <span class="badge" :class="writes.state.server_enabled ? 'badge-warning' : 'badge-outline'">{{ writes.state.server_enabled ? 'On' : 'Off' }}</span>
          Writes allowed: <span class="badge" :class="writes.state.allowed ? 'badge-warning' : 'badge-success'">{{ writes.state.allowed ? 'Yes' : 'No' }}</span></p>
        <p class="hint">Needs an owner who has signed in with a code (MFA).</p>
        <div class="dialog-actions">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="writes = null">Close</button>
          <button v-if="writes.state.router_enabled" class="btn" type="button" :disabled="busy" @click="setWrites(false)">Turn off for this router</button>
          <button v-else class="btn" type="button" :disabled="busy" @click="setWrites(true)">Turn on for this router</button>
        </div>
      </div>
    </AppDialog>

    <RouterPreviewDialog v-if="preview" :router-id="preview.id" :router-name="preview.name" @close="preview = null" />
    <RouterTunnelDialog v-if="tunnel" :router-id="tunnel.id" :router-name="tunnel.name" @close="tunnel = null" />
    <RouterScriptDialog v-if="scripts" :router-id="scripts.id" :router-name="scripts.name" @close="scripts = null" />
    <RouterHealthDialog v-if="healthTools" :router-id="healthTools.id" :router-name="healthTools.name" @close="healthTools = null" />
    <CopyPlansDialog v-if="copyPlans" :target-id="copyPlans.id" :target-name="copyPlans.name" :routers="rows" @close="copyPlans = null" />
    <HotspotChangesDialog v-if="hotspot" :router-id="hotspot.id" :router-name="hotspot.name" @close="hotspot = null" />

    <div class="grid-4" role="group" aria-label="Filter routers by health">
      <button v-for="c in ([['all', 'Active routers'], ['ok', 'Healthy'], ['attention', 'Needs attention'], ['nodata', 'No data yet']] as const)" :key="c[0]"
        class="card kpi kpi-filter" :class="{ 'kpi-on': bucket === c[0] }" type="button" :aria-pressed="bucket === c[0]" @click="bucket = c[0]">
        <div class="card-header"><span class="description">{{ c[1] }}</span></div>
        <div class="card-content kpi-value">{{ counts[c[0]] }}</div>
      </button>
    </div>

    <div class="card card-flush">
      <div class="card-header">
        <h2>Registered routers</h2>
        <div class="actions">
          <input v-model="find" class="input" type="search" placeholder="Name, site or address" aria-label="Search routers" maxlength="64" />
          <button class="btn btn-outline btn-sm" type="button" :disabled="loading || busy" @click="load()">Refresh</button>
        </div>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Router</th><th>Management address</th><th>Health</th><th>Updated</th><th v-if="canManage">Actions</th></tr></thead>
          <tbody>
            <tr v-for="row in shownRows" :key="row.id">
              <td><div class="cell-primary">{{ row.name }}</div><div class="cell-secondary">{{ row.site || 'No site' }}</div></td>
              <td class="mono">{{ row.management_ip }}:{{ row.api_port }}</td>
              <td>
                <span class="badge" :class="healthView(row).tone">{{ healthView(row).text }}</span>
                <div v-if="healthView(row).note" class="cell-secondary">{{ healthView(row).note }}</div>
                <RouterLink v-if="incidentRouters.has(row.id)" to="/network/incidents" class="badge badge-destructive">Incident</RouterLink>
              </td>
              <td>{{ formatTime(row.updated_at) }}</td>
              <td v-if="canManage">
                <div v-if="!row.retired_at" class="actions">
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="healthTools = row">Health</button>
                  <button v-if="canCredentials" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="tunnel = row">Tunnel</button>
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="scripts = row">Scripts</button>
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="preview = row">Preview</button>
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="openForm('edit', row)">Edit</button>
                  <button v-if="canCredentials" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="openForm('credentials', row)">Credentials</button>
                  <button v-if="canWrites" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="openWrites(row)">Writes</button>
                  <button v-if="canWrites" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="hotspot = row">Hotspot</button>
                  <button v-if="canPlans" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="copyPlans = row">Copy plans</button>
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="retire(row)">Retire</button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="!shownRows.length" :loading="loading" :text="rows.length ? 'No routers match.' : 'No routers registered.'" />
      </div>
      <div v-if="next" class="card-content">
        <button class="btn btn-outline" type="button" :disabled="loading || busy" @click="load(true)">Load more</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; }
.stack { display: flex; flex-direction: column; gap: 10px; }
.section { grid-column: 1 / -1; margin: 6px 0 0; font-size: .8rem; font-weight: 600; text-transform: uppercase; letter-spacing: .04em; opacity: .7; }
.callout { padding: 8px 10px; border-left: 3px solid var(--warning, #b7791f); background: rgba(183, 121, 31, .08); border-radius: 4px; font-size: .9rem; }
.hint.good { color: #2f7d4f; }
.hint.bad { color: #b3261e; }
</style>
