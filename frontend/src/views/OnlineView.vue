<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref } from 'vue'
import AppDialog from '../components/AppDialog.vue'
import RowActions, { type Action } from '../components/RowActions.vue'
import { api, ApiError, formatTime } from '../api'
import { notify } from '../ui'
import { can } from '../session'

interface Online {
  kind: 'hotspot' | 'monthly'; session_id: string; router: string; customer?: string; account?: string
  device?: string; started_at: string; seconds: number; bytes_in: number; bytes_out: number; can_block: boolean; blocked?: boolean
}
interface Blocked { id: string; device: string; note: string; created_at: string }

const items = ref<Online[]>([])
const blocked = ref<Blocked[]>([])
const note = ref('')
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const dialog = ref(false)
const form = reactive({ mac: '', note: '' })
const canManage = computed(() => can('customers.manage'))
let timer: number | undefined

const mb = (n: number) => (n / 1_000_000).toFixed(1) + ' MB'
const span = (s: number) => (s >= 3600 ? Math.floor(s / 3600) + ' h ' + Math.floor((s % 3600) / 60) + ' min' : Math.max(0, Math.floor(s / 60)) + ' min')

async function load() {
  loading.value = true
  try {
    const [o, b] = await Promise.all([
      api<{ items: Online[]; note: string }>('GET', '/online'),
      api<{ items: Blocked[] }>('GET', '/blocked-devices'),
    ])
    items.value = o.items
    note.value = o.note
    blocked.value = b.items
    error.value = ''
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function actions(row: Online): Action[] {
  if (!canManage.value) return []
  const list: Action[] = [{ key: 'end', label: 'End session', icon: 'power', short: 'End' }]
  if (row.can_block) list.push({ key: 'block', label: 'Block this device', destructive: true, icon: 'ban', short: 'Block' })
  return list
}

async function act(row: Online, key: string) {
  busy.value = true
  try {
    if (key === 'end') await api('POST', `/online/${encodeURIComponent(row.session_id)}/end`, {})
    if (key === 'block') await api('POST', '/blocked-devices', { session_id: row.session_id })
    notify('success', 'updated')
    await load()
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    busy.value = false
  }
}

async function blockTyped() {
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/blocked-devices', { mac: form.mac, note: form.note })
    dialog.value = false
    form.mac = ''
    form.note = ''
    notify('success', 'updated')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not block that device'
  } finally {
    busy.value = false
  }
}

async function unblock(row: Blocked) {
  busy.value = true
  try {
    await api('DELETE', `/blocked-devices/${row.id}`)
    notify('success', 'updated')
    await load()
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    busy.value = false
  }
}

onMounted(() => { void load(); timer = window.setInterval(load, 60_000) })
onUnmounted(() => window.clearInterval(timer))
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Online now</h1>
        <p class="muted">Who is connected, as last reported by your routers. {{ note }}</p>
      </div>
      <button v-if="canManage" class="btn" @click="dialog = true">Block a device</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>

    <div class="card">
      <div class="card-content">
        <table>
          <thead><tr><th>Who</th><th>Router</th><th>Online for</th><th>Used</th><th v-if="canManage" /></tr></thead>
          <tbody>
            <tr v-for="r in items" :key="r.session_id">
              <td>
                <template v-if="r.kind === 'monthly'"><div class="cell-primary">{{ r.customer }}</div><div class="cell-secondary mono">{{ r.account }}</div></template>
                <template v-else><div class="cell-primary">Hotspot device</div><div class="cell-secondary mono">{{ r.device }}<span v-if="r.blocked"> · blocked</span></div></template>
              </td>
              <td>{{ r.router || '—' }}</td>
              <td>{{ span(r.seconds) }}<div class="cell-secondary">since {{ formatTime(r.started_at) }}</div></td>
              <td>{{ mb(r.bytes_in) }} down · {{ mb(r.bytes_out) }} up</td>
              <td v-if="canManage"><RowActions :actions="actions(r)" label="Session actions" :disabled="busy" @select="act(r, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <p v-if="!items.length" class="empty">{{ loading ? 'Loading…' : 'Nobody is reported online.' }}</p>
      </div>
    </div>

    <div class="card">
      <div class="card-header"><h2>Blocked devices</h2><p class="description">Refused at the next login. A device is kept only as a one-way code, never its address.</p></div>
      <div class="card-content">
        <table v-if="blocked.length">
          <thead><tr><th>Device</th><th>Note</th><th>Blocked</th><th v-if="canManage" /></tr></thead>
          <tbody>
            <tr v-for="b in blocked" :key="b.id">
              <td class="mono">{{ b.device }}</td><td>{{ b.note || '—' }}</td><td>{{ formatTime(b.created_at) }}</td>
              <td v-if="canManage" class="actions"><button class="btn btn-ghost btn-sm" :disabled="busy" @click="unblock(b)">Unblock</button></td>
            </tr>
          </tbody>
        </table>
        <p v-else class="empty">No blocked devices.</p>
      </div>
    </div>

    <AppDialog v-if="dialog" title="Block a device" :busy="busy" @close="dialog = false">
      <form class="dialog-form" aria-label="Block a device" @submit.prevent="blockTyped">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="b-mac">Device address</label><input id="b-mac" v-model="form.mac" class="input mono" placeholder="AA:BB:CC:00:11:22" autocapitalize="characters" autocomplete="off" required /></div>
        <div class="field"><label for="b-note">Note (optional)</label><input id="b-note" v-model="form.note" class="input" maxlength="80" /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy || !form.mac">{{ busy ? 'Blocking…' : 'Block' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = false">Cancel</button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>
