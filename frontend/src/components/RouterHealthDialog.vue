<script setup lang="ts">
// Router health tools: read-only. It shows what Stemic already knows about a router (last check, load, version,
// open incidents, write switch) and what to look at first. Nothing here contacts or changes the router.
import { onMounted, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { api, formatTime, type RouterHealth, type RouterHealthStatus } from '../api'
import { can } from '../session'

const props = defineProps<{ routerId: string; routerName: string }>()
const emit = defineEmits<{ close: [] }>()

type Sample = {
  captured_at: string; fresh: boolean; complete: boolean; result: string
  cpu_percent: number | null; memory_percent: number | null
  version_major: number | null; version_minor: number | null; version_patch: number | null
  interface_count: number | null; package_count: number | null
}
type Observation = Sample & { last_good: Sample | null; mock_only: boolean }
type Incident = { id: string; router_id: string; kind: 'unreachable' | 'degraded' | 'overloaded'; state: string; opened_at: string; acknowledged_at: string | null; ticket_number: number | null }
type IncidentPage = { items: Incident[] }
type WriteState = { router_enabled: boolean; server_enabled: boolean; allowed: boolean }

const loading = ref(true)
const failed = ref(false)
const health = ref<RouterHealth | null>(null)
const obs = ref<Observation | null>(null)
const incidents = ref<Incident[]>([])
const writes = ref<WriteState | null>(null)

const LABEL: Record<RouterHealthStatus, { text: string; tone: string }> = {
  healthy: { text: 'Healthy', tone: 'badge-success' },
  degraded: { text: 'Degraded', tone: 'badge-warning' },
  stale: { text: 'Out of date', tone: 'badge-warning' },
  unreachable: { text: 'Unreachable', tone: 'badge-destructive' },
  authentication_failed: { text: 'Login rejected', tone: 'badge-destructive' },
  tls_failed: { text: 'Certificate mismatch', tone: 'badge-destructive' },
  unknown: { text: 'No data yet', tone: 'badge-outline' },
}
// What to look at first, in plain words, for each status. Fixed text: nothing from the router is shown here.
const ADVICE: Record<RouterHealthStatus, string[]> = {
  healthy: ['Nothing to do. Customers who cannot connect most likely have a plan or payment issue, not a router issue.'],
  degraded: ['The router answers but some reads fail. Check the router\u2019s CPU and memory on its own screen.', 'If it keeps happening, restart the management service on the router at a quiet hour.'],
  stale: ['The last check is old. Use Refresh on the router list. If it stays out of date, check that the server can reach the router\u2019s management address.'],
  unreachable: ['Check the router has power and its internet or tunnel link is up.', 'Check the management address and port in the router record are still correct.', 'Open an incident ticket if customers are affected.'],
  authentication_failed: ['The router refused the saved login. Someone may have changed the router\u2019s API user or password.', 'Use Credentials on the router list to replace the connection details.'],
  tls_failed: ['The router\u2019s certificate no longer matches the saved fingerprint. Check it was not replaced on purpose before updating the fingerprint under Credentials.', 'Never accept a changed certificate you did not expect.'],
  unknown: ['No check has run yet. Wait a few minutes, then refresh.'],
}
const KIND: Record<Incident['kind'], string> = { unreachable: 'Not answering', degraded: 'Answering with errors', overloaded: 'High CPU or memory' }

function pct(v: number | null | undefined): string {
  return v === null || v === undefined ? 'n/a' : v + '%'
}
function version(s: Sample): string {
  return s.version_major === null ? 'unknown' : [s.version_major, s.version_minor ?? 0, s.version_patch ?? 0].join('.')
}

async function loadAll() {
  loading.value = true; failed.value = false
  try {
    const [h, o] = await Promise.all([
      api<RouterHealth>('GET', '/routers/' + props.routerId + '/health'),
      api<Observation | null>('GET', '/routers/' + props.routerId + '/observation'),
    ])
    health.value = h; obs.value = o
    const [inc, w] = await Promise.allSettled([
      api<IncidentPage>('GET', '/network/incidents?state=open'),
      can('routers.writes') ? api<WriteState>('GET', '/routers/' + props.routerId + '/writes') : Promise.resolve(null),
    ])
    incidents.value = inc.status === 'fulfilled' ? inc.value.items.filter((i) => i.router_id === props.routerId) : []
    writes.value = w.status === 'fulfilled' ? w.value : null
  } catch {
    failed.value = true
  } finally {
    loading.value = false
  }
}
onMounted(loadAll)
</script>

<template>
  <AppDialog wide :title="'Router health: ' + routerName" :busy="loading" @close="emit('close')">
    <div class="stack">
      <p class="hint">Read-only. This page shows what Stemic already knows and what to look at first. It does not contact or change the router.</p>
      <p v-if="loading" class="hint">Loading…</p>
      <p v-else-if="failed" class="error-text" role="alert">Health could not be loaded. Try again in a moment.</p>
      <template v-else-if="health">
        <p>Status:
          <span class="badge" :class="LABEL[health.status].tone">{{ LABEL[health.status].text }}</span>
          <span v-if="health.mock_only" class="hint"> Test data only; no live router is being read yet.</span></p>
        <p v-if="health.polling_slowed" class="hint">Checks are slowed{{ health.polling_slow_reason ? ': ' + health.polling_slow_reason : '.' }}</p>

        <h3>What to look at first</h3>
        <ul class="list"><li v-for="line in ADVICE[health.status]" :key="line">{{ line }}</li></ul>

        <h3>Last check</h3>
        <div v-if="obs" class="table-wrap">
          <table>
            <thead><tr><th></th><th>Latest check</th><th>Last good check</th></tr></thead>
            <tbody>
              <tr><td>When</td><td>{{ formatTime(obs.captured_at) }}{{ obs.fresh ? '' : ' (old)' }}</td><td>{{ obs.last_good ? formatTime(obs.last_good.captured_at) : 'none yet' }}</td></tr>
              <tr><td>Complete</td><td>{{ obs.complete ? 'Yes' : 'No' }}</td><td>{{ obs.last_good ? 'Yes' : '' }}</td></tr>
              <tr><td>CPU</td><td>{{ pct(obs.cpu_percent) }}</td><td>{{ pct(obs.last_good?.cpu_percent) }}</td></tr>
              <tr><td>Memory</td><td>{{ pct(obs.memory_percent) }}</td><td>{{ pct(obs.last_good?.memory_percent) }}</td></tr>
              <tr><td>RouterOS version</td><td>{{ version(obs) }}</td><td>{{ obs.last_good ? version(obs.last_good) : '' }}</td></tr>
              <tr><td>Interfaces / packages</td><td>{{ obs.interface_count ?? 'n/a' }} / {{ obs.package_count ?? 'n/a' }}</td><td>{{ obs.last_good ? (obs.last_good.interface_count ?? 'n/a') + ' / ' + (obs.last_good.package_count ?? 'n/a') : '' }}</td></tr>
            </tbody>
          </table>
        </div>
        <p v-else class="hint">No check has been recorded yet.</p>

        <h3>Open incidents</h3>
        <ul v-if="incidents.length" class="list">
          <li v-for="i in incidents" :key="i.id">{{ KIND[i.kind] }}, opened {{ formatTime(i.opened_at) }}{{ i.acknowledged_at ? ', acknowledged' : '' }}{{ i.ticket_number ? ', ticket #' + i.ticket_number : '' }}</li>
        </ul>
        <p v-else class="hint">None. <RouterLink to="/network/incidents" @click="emit('close')">See all incidents</RouterLink></p>

        <template v-if="writes">
          <h3>Router changes</h3>
          <p>Writes allowed: <span class="badge" :class="writes.allowed ? 'badge-warning' : 'badge-success'">{{ writes.allowed ? 'Yes' : 'No' }}</span>
            <span class="hint"> Stemic only reads this router unless an owner turns writes on.</span></p>
        </template>
      </template>
      <div class="dialog-actions">
        <button class="btn btn-outline" type="button" :disabled="loading" @click="loadAll">Refresh</button>
        <button class="btn btn-outline" type="button" @click="emit('close')">Close</button>
      </div>
    </div>
  </AppDialog>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.list { margin: 0; padding-left: 18px; }
h3 { margin: 4px 0 0; font-size: 1rem; }
</style>
