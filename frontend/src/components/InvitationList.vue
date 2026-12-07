<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import { api, formatTime, invitationStatus, type Invitation, type IssuedInvitation } from '../api'

const props = defineProps<{
  path: string
  revision: number
  tenantNames?: Record<string, string>
}>()
const emit = defineEmits<{ issued: [value: IssuedInvitation]; changed: [] }>()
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
async function act(row: Invitation, action: 'resend' | 'revoke') {
  if (busy.value) return
  if (!window.confirm(action === 'resend'
    ? 'Replace the old link and send a new invitation?'
    : 'Revoke this invitation? The old link will stop working.')) return
  busy.value = row.id
  error.value = ''
  try {
    if (action === 'resend') {
      emit('issued', await api<IssuedInvitation>('POST', props.path + '/' + row.id + '/resend', {}))
    } else {
      await api<void>('POST', props.path + '/' + row.id + '/revoke', {})
    }
    emit('changed')
    await load()
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = ''
  }
}
onMounted(load)
watch(() => props.revision, load)
</script>

<template>
  <div class="card card-flush">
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
              <template v-if="!row.accepted_at && !row.revoked_at">
                <button type="button" class="btn btn-outline btn-sm" :disabled="!!busy" @click="act(row, 'resend')">Resend</button>
                <button type="button" class="btn btn-outline btn-sm" :disabled="!!busy" @click="act(row, 'revoke')">Revoke</button>
              </template>
            </td>
          </tr>
        </tbody>
      </table>
      <p v-if="!rows.length" class="empty">No invitations.</p>
    </div>
  </div>
</template>
