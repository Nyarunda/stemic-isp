<script setup lang="ts">
import Empty from '../components/Empty.vue'
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { api, formatTime } from '../api'
import { can, session } from '../session'
import { notify } from '../ui'
import TicketDialog from '../components/TicketDialog.vue'
import RowActions, { type Action } from '../components/RowActions.vue'
import AppDialog from '../components/AppDialog.vue'

interface Incident {
  id: string; router_id: string; router_name: string; kind: 'unreachable' | 'degraded' | 'overloaded'
  state: 'open' | 'resolved'; opened_at: string; last_seen_at: string; resolved_at: string | null
  acknowledged_at: string | null; ticket_id: string | null; ticket_number: number | null
}
interface IncidentPage { items: Incident[]; routers: number; routers_checked: number; checks_active: boolean }

const data = ref<IncidentPage | null>(null)
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const show = ref<'open' | 'resolved' | ''>('open')
const confirm = ref<Incident | null>(null)
const canManage = computed(() => can('routers.manage'))
const canTicket = computed(() => canManage.value && can('tickets.manage'))
const KIND: Record<Incident['kind'], { text: string; tone: string }> = {
  unreachable: { text: 'Not answering', tone: 'badge-destructive' },
  degraded: { text: 'Answering with errors', tone: 'badge-warning' },
  overloaded: { text: 'High CPU or memory', tone: 'badge-warning' },
}
let timer: ReturnType<typeof setInterval> | undefined
let generation = 0

async function load(quiet = false) {
  const request = ++generation
  const tenant = session.me?.active_tenant?.id
  if (!quiet) loading.value = true
  error.value = ''
  try {
    const result = await api<IncidentPage>('GET', '/network/incidents' + (show.value ? `?state=${show.value}` : ''))
    if (request === generation && tenant === session.me?.active_tenant?.id) data.value = result
  } catch (e) {
    if (request === generation) error.value = e instanceof Error ? e.message : String(e)
  } finally { if (request === generation) loading.value = false }
}
// A linked ticket opens in a window over this list.
const ticketView = ref('')
function actions(i: Incident): Action[] {
  const list: Action[] = []
  if (canManage.value && i.state === 'open' && !i.acknowledged_at) list.push({ key: 'ack', label: 'Acknowledge', icon: 'check', short: 'Ack' })
  if (canTicket.value && !i.ticket_id) list.push({ key: 'ticket', label: 'Open a ticket', icon: 'ticket', short: 'Ticket' })
  if (i.ticket_id) list.push({ key: 'view', label: 'View ticket', icon: 'view', short: 'View' })
  return list
}
async function act(i: Incident, key: string) {
  if (busy.value) return
  if (key === 'view' && i.ticket_id) { ticketView.value = i.ticket_id; return }
  if (key === 'ticket') { confirm.value = i; return }
  if (key !== 'ack') return
  busy.value = true; error.value = ''
  try {
    await api<Incident>('POST', `/network/incidents/${i.id}/acknowledge`, {})
    notify('success', 'incidentAcknowledged')
    await load(true)
  } catch (e) {
    notify('error', 'failed')
    error.value = e instanceof Error ? e.message : String(e)
  } finally { busy.value = false }
}
async function openTicket() {
  const i = confirm.value
  if (!i || busy.value) return
  busy.value = true; error.value = ''
  try {
    await api<Incident>('POST', `/network/incidents/${i.id}/ticket`, {})
    confirm.value = null
    notify('success', 'incidentTicket')
    await load(true)
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally { busy.value = false }
}

onMounted(() => { void load(); timer = setInterval(() => void load(true), 60000) })
onBeforeUnmount(() => { generation++; clearInterval(timer) })
watch(show, () => void load())
watch(() => session.me?.active_tenant?.id, () => { data.value = null; void load() })
</script>

<template>
  <div v-if="can('routers.read')" class="page">
    <div class="page-head">
      <div>
        <h1>Network incidents</h1>
        <p class="muted">Routers that stopped answering, answer with errors, or run hot. Opened from stored router checks, and resolved by later healthy checks. Nothing here changes a router.</p>
      </div>
      <div class="actions">
        <select v-model="show" class="input" aria-label="Show">
          <option value="open">Open</option><option value="resolved">Resolved</option><option value="">All</option>
        </select>
        <button class="btn btn-outline" type="button" :disabled="loading" @click="load()">Refresh</button>
      </div>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="data && !data.checks_active" class="notice" role="status">
      No router checks are running yet, so there is nothing to report. Incidents appear once routers are being checked.
    </p>
    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Router</th><th>Problem</th><th>Since</th><th>Status</th><th>Ticket</th><th><span class="sr-only">Actions</span></th></tr></thead>
          <tbody>
            <tr v-for="i in data?.items ?? []" :key="i.id">
              <td><div class="cell-primary">{{ i.router_name }}</div></td>
              <td><span class="badge" :class="KIND[i.kind].tone">{{ KIND[i.kind].text }}</span></td>
              <td>{{ formatTime(i.opened_at) }}</td>
              <td>
                <span class="badge" :class="i.state === 'open' ? 'badge-warning' : 'badge-success'">{{ i.state === 'open' ? 'Open' : 'Resolved' }}</span>
                <div v-if="i.acknowledged_at" class="cell-secondary">Acknowledged</div>
                <div v-if="i.resolved_at" class="cell-secondary">{{ formatTime(i.resolved_at) }}</div>
              </td>
              <td><RouterLink v-if="i.ticket_id" :to="'/tickets/' + i.ticket_id">#{{ i.ticket_number ?? 'ticket' }}</RouterLink><span v-else class="muted">None</span></td>
              <td><RowActions v-if="actions(i).length" :actions="actions(i)" :label="'Actions for ' + i.router_name" :disabled="busy" @select="act(i, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="!(data?.items.length)" :loading="loading" :text="show === 'open' ? 'No open incidents.' : 'No incidents.'" />
      </div>
    </div>

    <AppDialog v-if="confirm" title="Open a ticket" :busy="busy" @close="confirm = null">
      <div class="stack">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <p>Open a support ticket for the incident on {{ confirm.router_name }}? It follows your response targets.</p>
        <div class="dialog-actions">
          <button class="btn" type="button" :disabled="busy" @click="openTicket">{{ busy ? 'Opening…' : 'Open ticket' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="confirm = null">Cancel</button>
        </div>
      </div>
    </AppDialog>
    <TicketDialog v-if="ticketView" :ticket-id="ticketView" @close="ticketView = ''" />
  </div>
  <p v-else class="error-text" role="alert">You do not have permission to view network incidents.</p>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
.sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
</style>
