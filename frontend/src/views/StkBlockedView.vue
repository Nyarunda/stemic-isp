<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { ApiError, api, formatTime } from '../api'
import AppDialog from '../components/AppDialog.vue'
import Empty from '../components/Empty.vue'
import { can } from '../session'
import { notify } from '../ui'

// Numbers the hotspot portal will not send an M-Pesa payment prompt to. The customer can still pay by paybill.
type Row = { phone: string; reason: string; created_at: string; created_by: string | null }
const rows = ref<Row[]>([])
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const dialog = ref(false)
const form = reactive({ phone: '', reason: '' })
const canManage = computed(() => can('payments.verify'))

async function load() {
  loading.value = true
  try {
    rows.value = await api<Row[]>('GET', '/mpesa/blocked-numbers')
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    loading.value = false
  }
}
function openAdd() {
  form.phone = ''
  form.reason = ''
  error.value = ''
  dialog.value = true
}
async function add() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/mpesa/blocked-numbers', { phone: form.phone, reason: form.reason })
    dialog.value = false
    notify('success', 'created')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not block that number'
  } finally {
    busy.value = false
  }
}
async function unblock(row: Row) {
  if (busy.value) return
  busy.value = true
  try {
    await api('DELETE', `/mpesa/blocked-numbers/${encodeURIComponent(row.phone)}`)
    notify('success', 'updated')
    await load()
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    busy.value = false
  }
}
onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Blocked numbers</h1>
        <p class="muted">The hotspot page will not send an M-Pesa payment prompt to these numbers. Anyone can still pay by paybill, and payments already made are not affected.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" @click="openAdd">Block a number</button>
    </div>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="rows.length">
          <thead><tr><th>Number</th><th>Reason</th><th>Blocked</th><th>By</th><th v-if="canManage"></th></tr></thead>
          <tbody>
            <tr v-for="r in rows" :key="r.phone">
              <td class="mono">{{ r.phone }}</td>
              <td>{{ r.reason || '—' }}</td>
              <td>{{ formatTime(r.created_at) }}</td>
              <td>{{ r.created_by ?? '—' }}</td>
              <td v-if="canManage"><button class="btn btn-ghost btn-sm" type="button" :disabled="busy" @click="unblock(r)">Unblock</button></td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" text="No numbers are blocked." />
      </div>
    </div>

    <AppDialog v-if="dialog" title="Block a number" :busy="busy" @close="dialog = false">
      <form class="dialog-form" aria-label="Block a number" @submit.prevent="add">
        <div class="field">
          <label for="block-phone">Mobile number</label>
          <input id="block-phone" v-model="form.phone" class="input" inputmode="tel" autocomplete="off" required placeholder="0712 345 678" />
        </div>
        <div class="field">
          <label for="block-reason">Reason (optional)</label>
          <input id="block-reason" v-model="form.reason" class="input" maxlength="200" />
        </div>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = false">Cancel</button>
          <button class="btn" type="submit" :disabled="busy || !form.phone.trim()">Block number</button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>
