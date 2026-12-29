<script setup lang="ts">
import Empty from './Empty.vue'
import { onMounted, onBeforeUnmount, ref, watch } from 'vue'
import AppDialog from './AppDialog.vue'
import RowActions from './RowActions.vue'
import InvitationDelivery from './InvitationDelivery.vue'
import { notify } from '../ui'
import { session } from '../session'
import { api, formatTime, invitationStatus, type Invitation, type IssuedInvitation } from '../api'

const props = defineProps<{
  path: string
  revision: number
  tenantNames?: Record<string, string>
}>()
const emit = defineEmits<{ changed: [] }>()
const selected = ref<Invitation | null>(null)
const operation = ref<'resend' | 'revoke'>('resend')
const issued = ref<IssuedInvitation | null>(null)
const actionError = ref('')
let alive = true
function choose(row: Invitation, key: string) {
  if (busy.value || row.accepted_at || row.revoked_at || (key !== 'resend' && key !== 'revoke')) return
  selected.value = row; operation.value = key; issued.value = null; actionError.value = ''
}
function close() { if (busy.value) return; selected.value = null; issued.value = null; actionError.value = '' }
function tenantName(row: Invitation) { return props.tenantNames?.[row.tenant_id] ?? session.me?.memberships.find(m => m.tenant_id === row.tenant_id)?.name ?? row.tenant_id }

const rows = ref<Invitation[]>([])
const error = ref('')
const busy = ref('')
let generation = 0

async function load() {
  const current = ++generation
  error.value = ''
  try {
    const next = await api<Invitation[]>('GET', props.path)
    if (current === generation) rows.value = next
  } catch (e) {
    if (current === generation) error.value = e instanceof Error ? e.message : String(e)
  }
}
async function act() {
  const row = selected.value, action = operation.value
  if (!row || busy.value || issued.value) return
  const tenant = session.me?.active_tenant?.id
  const current = () => alive && tenant === session.me?.active_tenant?.id
  busy.value = row.id
  actionError.value = ''
  try {
    if (action === 'resend') {
      const result = await api<IssuedInvitation>('POST', props.path + '/' + row.id + '/resend', {})
      if (!current()) return
      issued.value = result
      notify(result.delivery === 'failed' ? 'warning' : 'success', result.delivery === 'failed' ? 'invitationFailed' : 'invited')
    } else {
      await api<void>('POST', props.path + '/' + row.id + '/revoke', {})
      if (!current()) return
      selected.value = null
      notify('success', 'invitationRevoked')
    }
    emit('changed')
    await load()
  } catch (e) {
    if (current()) { actionError.value = e instanceof Error ? e.message : String(e); notify('error', 'failed') }
  } finally {
    busy.value = ''
  }
}
onBeforeUnmount(() => { alive = false; generation++ })
watch(() => session.me?.active_tenant?.id, () => { generation++; rows.value = []; selected.value = null; issued.value = null; actionError.value = ''; void load() })
onMounted(load)
watch(() => props.revision, load)
</script>

<template>
  <div class="card card-flush">
    <AppDialog v-if="selected" :title="issued ? 'Invitation details' : operation === 'resend' ? 'Resend invitation' : 'Revoke invitation'" :busy="!!busy" @close="close">
      <InvitationDelivery v-if="issued" :issued="issued" @dismiss="close" />
      <template v-else>
        <p><strong>{{ selected.email }}</strong> · {{ tenantName(selected) }}</p>
        <p v-if="operation === 'resend'">Resending creates a new single-use link and invalidates the old link.</p>
        <p v-else>Revoking invalidates the invitation link. This cannot be undone.</p>
        <p v-if="actionError" class="error-text" role="alert">{{ actionError }}</p>
        <div class="confirm-actions">
          <button type="button" class="btn" :class="{ 'btn-destructive': operation === 'revoke' }" :disabled="!!busy" @click="act">{{ busy ? 'Working…' : operation === 'resend' ? 'Resend invitation' : 'Revoke invitation' }}</button>
          <button type="button" class="btn btn-outline" :disabled="!!busy" @click="close">Cancel</button>
        </div>
      </template>
    </AppDialog>
    <div class="card-header">
      <h2>Invitations</h2>
      <p class="description">Pending and historical invitations. Resend creates a new single-use link and invalidates the previous link.</p>
      <button class="btn btn-outline btn-sm" type="button" @click="load">Refresh</button>
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    </div>
    <div class="table-wrap">
      <table>
        <thead><tr><th v-if="tenantNames">ISP</th><th>Recipient</th><th>Role</th><th>Status</th><th>Delivery</th><th>Expires</th><th>Actions</th></tr></thead>
        <tbody>
          <tr v-for="row in rows" :key="row.id">
            <td v-if="tenantNames">{{ tenantNames[row.tenant_id] ?? row.tenant_id }}</td>
            <td><div class="cell-primary">{{ row.display_name }}</div><div class="cell-secondary">{{ row.email }}</div></td>
            <td>{{ row.role_key }}</td>
            <td><span class="badge badge-outline">{{ invitationStatus(row) }}</span></td>
            <td>{{ row.delivery_status }}</td>
            <td>{{ formatTime(row.expires_at) }}</td>
            <td>
              <RowActions v-if="!row.accepted_at && !row.revoked_at" :actions="[{ key: 'resend', label: 'Resend', icon: 'send', short: 'Resend' }, { key: 'revoke', label: 'Revoke', destructive: true, icon: 'x', short: 'Revoke' }]" :label="'Actions for invitation to ' + row.email" :disabled="!!busy" @select="choose(row, $event)" />
            </td>
          </tr>
        </tbody>
      </table>
      <Empty v-if="!rows.length" text="No invitations." />
    </div>
  </div>
</template>

<style scoped>
.confirm-actions { display:flex; gap:8px; flex-wrap:wrap; }
</style>
