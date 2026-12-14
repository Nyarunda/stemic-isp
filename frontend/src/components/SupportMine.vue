<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { ApiError, formatTime } from '../api'
import { notify } from '../ui'
import { myRequests, recoverAccess, statusLabel, toastCommonFailure, verificationExpired, type SavedRequest, type SupportTicketSummary } from '../support'

const props = defineProps<{ slug: string; grant: string }>()
const emit = defineEmits<{ close: []; open: [saved: SavedRequest]; expired: [] }>()
const items = ref<SupportTicketSummary[]>([])
const loading = ref(true)
const busyNumber = ref<number | null>(null)
const error = ref('')
let disposed = false

async function load() {
  loading.value = true; error.value = ''
  try {
    const result = await myRequests(props.slug, props.grant)
    if (!disposed) items.value = result.items
  } catch (e) {
    if (disposed) return
    if (verificationExpired(e)) { notify('warning', 'verificationExpired'); emit('expired'); return }
    if (!toastCommonFailure(e)) error.value = 'Your requests could not be loaded. Try again.'
  } finally { if (!disposed) loading.value = false }
}

// Opening a request issues a fresh access key (the old one stops working), so
// this is also how a lost key is recovered.
async function open(row: SupportTicketSummary) {
  if (busyNumber.value !== null) return
  busyNumber.value = row.number; error.value = ''
  try {
    const result = await recoverAccess(props.slug, props.grant, row.number)
    if (disposed) return
    notify('success', 'keyIssued')
    emit('open', { number: result.number, token: result.access_token })
  } catch (e) {
    if (disposed) return
    if (verificationExpired(e)) { notify('warning', 'verificationExpired'); emit('expired'); return }
    if (e instanceof ApiError && e.status === 404) { error.value = 'That request can no longer be opened from here.'; await load() }
    else if (!toastCommonFailure(e)) error.value = 'The request could not be opened. Try again.'
  } finally { busyNumber.value = null }
}
onMounted(load)
onBeforeUnmount(() => { disposed = true })
</script>
<template>
  <AppDialog title="Your requests" :busy="busyNumber !== null" @close="emit('close')">
    <p v-if="loading" class="muted">Loading…</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="!loading && !items.length && !error" class="muted">There are no requests for this number.</p>
    <ul v-if="items.length" class="list">
      <li v-for="row in items" :key="row.number" class="row">
        <div class="info">
          <strong>#{{ row.number }} · {{ row.subject }}</strong>
          <span class="muted">{{ row.category }} · updated {{ formatTime(row.updated_at) }}</span>
          <span class="badge badge-outline">{{ statusLabel(row.status) }}</span>
        </div>
        <button class="btn btn-outline btn-sm" type="button" :disabled="busyNumber !== null" @click="open(row)">{{ busyNumber === row.number ? 'Opening…' : 'Open' }}</button>
      </li>
    </ul>
    <p v-if="items.length" class="muted">Opening a request gives you a new access key and stops the old one working.</p>
  </AppDialog>
</template>
<style scoped>
.list { list-style:none; margin:0; padding:0; display:grid; gap:8px; }
.row { display:flex; gap:12px; align-items:center; justify-content:space-between; padding:10px 12px; border:1px solid var(--border); border-radius:var(--radius-md); }
.info { display:grid; gap:4px; min-width:0; overflow-wrap:anywhere; }
</style>
