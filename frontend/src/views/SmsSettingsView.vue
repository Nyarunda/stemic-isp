<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { ApiError, api } from '../api'
import { can } from '../session'

interface Settings { enabled: boolean; brand: string; sender_id: string | null; receipts_enabled: boolean; passes_enabled: boolean; daily_cap: number }
interface Overview {
  platform_enabled: boolean; settings: Settings | null; provider_configured: boolean
  sent_today: number; sent_this_month: number; queued: number; failed_30_days: number
}

interface Failed { id: string; kind: string; phone: string; last_error: string | null; attempts: number; created_at: string; can_resend: boolean }
const failed = ref<Failed[]>([])
const canResend = computed(() => can('customers.manage'))
const kindLabel = (k: string) => (k === 'payment_receipt' ? 'Payment receipt' : k === 'hotspot_pass' ? 'Hotspot pass' : 'Test')
const overview = ref<Overview | null>(null)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const canManage = computed(() => can('tenant.manage'))
const form = reactive({ enabled: false, brand: '', sender_id: '', receipts_enabled: true, passes_enabled: true, daily_cap: 200 })
const provider = reactive({ username: '', api_key: '' })
const testPhone = ref('')
const optPhone = ref('')

function message(e: unknown): string {
  return e instanceof ApiError || e instanceof Error ? e.message : String(e)
}

async function load() {
  try {
    overview.value = await api<Overview>('GET', '/sms/settings')
    const s = overview.value.settings
    if (s) Object.assign(form, { ...s, sender_id: s.sender_id ?? '' })
    failed.value = await api<Failed[]>('GET', '/sms/failed')
  } catch (e) {
    error.value = message(e)
  }
}

async function act(work: () => Promise<void>, done: string) {
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    await work()
    notice.value = done
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

const save = () => act(() => api('PUT', '/sms/settings', { ...form, sender_id: form.sender_id.trim() || null }), 'Settings saved.')
const saveProvider = () => act(async () => {
  await api('PUT', '/sms/provider', { username: provider.username, api_key: provider.api_key })
  provider.username = ''
  provider.api_key = ''
}, 'Provider login saved. It cannot be shown again.')
const sendTest = () => act(() => api('POST', '/sms/test', { phone: testPhone.value }), 'Test message queued.')
const resend = (id: string) => act(() => api('POST', `/sms/failed/${id}/resend`), 'Queued to send again.')
const optOut = (opted_out: boolean) => act(() => api('PUT', '/sms/opt-outs', { phone: optPhone.value, opted_out }), opted_out ? 'Number will not get notices.' : 'Number will get notices again.')

onMounted(load)
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>SMS notices</h1>
        <p class="description">Payment receipts and hotspot pass confirmations, sent through your own SMS provider account. Off until you turn it on.</p>
      </div>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="overview && !overview.platform_enabled" class="notice">SMS is switched off on this platform, so nothing will be sent yet.</p>

    <div v-if="overview" class="card">
      <div class="card-header"><h2>Activity</h2></div>
      <div class="card-content form-grid">
        <p>Sent today: <strong>{{ overview.sent_today }}</strong></p>
        <p>Sent this month: <strong>{{ overview.sent_this_month }}</strong></p>
        <p>Waiting: <strong>{{ overview.queued }}</strong></p>
        <p>Failed (30 days): <strong>{{ overview.failed_30_days }}</strong></p>
      </div>
    </div>

    <form class="card" @submit.prevent="save">
      <div class="card-header"><h2>Settings</h2></div>
      <div class="card-content form-grid">
        <label class="check"><input v-model="form.enabled" type="checkbox" :disabled="!canManage" /> Send SMS notices</label>
        <label class="check"><input v-model="form.receipts_enabled" type="checkbox" :disabled="!canManage" /> Payment receipts</label>
        <label class="check"><input v-model="form.passes_enabled" type="checkbox" :disabled="!canManage" /> Hotspot pass confirmations</label>
        <div class="field"><label for="sms-brand">Name shown in messages</label><input id="sms-brand" v-model="form.brand" class="input" maxlength="20" required :disabled="!canManage" /></div>
        <div class="field"><label for="sms-sender">Sender name (optional)</label><input id="sms-sender" v-model="form.sender_id" class="input" maxlength="11" :disabled="!canManage" /></div>
        <div class="field"><label for="sms-cap">Daily limit</label><input id="sms-cap" v-model.number="form.daily_cap" class="input" type="number" min="1" max="5000" :disabled="!canManage" /></div>
        <div v-if="canManage" class="actions"><button class="btn" type="submit" :disabled="busy">Save settings</button></div>
      </div>
    </form>

    <form v-if="canManage" class="card" @submit.prevent="saveProvider">
      <div class="card-header">
        <h2>Your SMS provider</h2>
        <p class="description">Africa's Talking username and API key. {{ overview?.provider_configured ? 'A login is saved.' : 'None saved yet.' }} Saved logins are never shown; enter new ones to replace.</p>
      </div>
      <div class="card-content form-grid">
        <div class="field"><label for="sms-user">Username</label><input id="sms-user" v-model="provider.username" class="input" autocomplete="off" required /></div>
        <div class="field"><label for="sms-key">API key</label><input id="sms-key" v-model="provider.api_key" class="input" type="password" autocomplete="new-password" required /></div>
        <div class="actions"><button class="btn" type="submit" :disabled="busy">Save provider login</button></div>
      </div>
    </form>

    <form v-if="canManage" class="card" @submit.prevent="sendTest">
      <div class="card-header"><h2>Send a test message</h2></div>
      <div class="card-content form-grid">
        <div class="field"><label for="sms-test">Phone number</label><input id="sms-test" v-model="testPhone" class="input" inputmode="tel" placeholder="0712 345 678" required /></div>
        <div class="actions"><button class="btn" type="submit" :disabled="busy">Send test</button></div>
      </div>
    </form>

    <div v-if="failed.length" class="card">
      <div class="card-header"><h2>Failed messages</h2><p class="description">Last 30 days. Sending again gives a message three fresh tries.</p></div>
      <div class="card-content">
        <table class="table">
          <thead><tr><th>When</th><th>Type</th><th>Phone</th><th>Reason</th><th></th></tr></thead>
          <tbody>
            <tr v-for="f in failed" :key="f.id">
              <td>{{ f.created_at.replace('T', ' ').slice(0, 16) }}</td>
              <td>{{ kindLabel(f.kind) }}</td>
              <td>{{ f.phone }}</td>
              <td>{{ f.last_error || '-' }}</td>
              <td><button v-if="canResend && f.can_resend" class="btn btn-outline" type="button" :disabled="busy" @click="resend(f.id)">Send again</button></td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div v-if="canManage" class="card">
      <div class="card-header"><h2>Do not message a number</h2><p class="description">For customers who asked not to get notices.</p></div>
      <div class="card-content form-grid">
        <div class="field"><label for="sms-opt">Phone number</label><input id="sms-opt" v-model="optPhone" class="input" inputmode="tel" /></div>
        <div class="actions">
          <button class="btn" type="button" :disabled="busy || !optPhone" @click="optOut(true)">Stop notices</button>
          <button class="btn btn-outline" type="button" :disabled="busy || !optPhone" @click="optOut(false)">Allow again</button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 16px; }
.check { display: flex; gap: 8px; align-items: center; }
</style>
