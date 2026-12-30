<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { ApiError, api } from '../api'
import TabBar from '../components/TabBar.vue'
import { can } from '../session'
import { useTab } from '../tabs'

interface Settings {
  enabled: boolean; brand: string; sender_id: string | null; receipts_enabled: boolean; passes_enabled: boolean; daily_cap: number
  invoice_due_enabled: boolean; invoice_overdue_enabled: boolean; expiry_enabled: boolean
  due_days_before: number; overdue_days_after: number; expiry_days_before: number
}
interface Overview {
  platform_enabled: boolean; settings: Settings | null; provider_configured: boolean
  sent_today: number; sent_this_month: number; queued: number; failed_30_days: number; credits: number | null; source: string
}

interface Message { id: string; kind: string; phone: string; state: string; attempts: number; last_error: string | null; created_at: string; sent_at: string | null; resends: number; can_resend: boolean }
const messages = ref<Message[]>([])
const filter = reactive({ state: '', kind: '', from: '', to: '' })
const canResend = computed(() => can('customers.manage'))
const kindLabels: Record<string, string> = {
  payment_receipt: 'Payment receipt', hotspot_pass: 'Hotspot pass', test: 'Test',
  invoice_due: 'Invoice due', invoice_overdue: 'Invoice overdue', subscription_expiry: 'Plan expiry', campaign: 'Campaign',
}
const kindLabel = (k: string) => kindLabels[k] ?? k
const stateLabel = (s: string) => ({ queued: 'Pending', sent: 'Sent', failed: 'Failed', skipped: 'Not sent' } as Record<string, string>)[s] ?? s
const reasons: Record<string, string> = {
  provider: 'The provider did not confirm delivery',
  platform_cap: 'Platform daily limit reached',
  daily_cap: 'Your daily limit was reached',
  no_credentials: 'No provider login saved',
  switched_off: 'Notices were switched off',
  platform_off: 'SMS was off on the platform',
  no_settings: 'SMS was not set up',
  database: 'Temporary system error',
  not_needed: 'Paid or renewed before it was sent',
  opted_out: 'Number opted out',
  stale: 'Too old to be useful',
  quiet_hours: 'Waiting for daytime (8am to 8pm)',
  no_credits: 'No SMS credits left. Ask the platform to add more',
}
const reason = (m: Message) => (m.last_error ? reasons[m.last_error] ?? 'Not sent' : '-')
const overview = ref<Overview | null>(null)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const canManage = computed(() => can('tenant.manage'))
const tabs = computed(() => [
  { key: 'messages', label: 'Messages' },
  { key: 'settings', label: 'Settings' },
  ...(canManage.value ? [{ key: 'provider', label: 'Provider' }, { key: 'blocked', label: 'Do not message' }] : []),
])
const { tab, setTab } = useTab(() => tabs.value.map((t) => t.key))
const form = reactive({
  enabled: false, brand: '', sender_id: '', receipts_enabled: true, passes_enabled: true, daily_cap: 200,
  invoice_due_enabled: false, invoice_overdue_enabled: false, expiry_enabled: false,
  due_days_before: 3, overdue_days_after: 3, expiry_days_before: 3,
})
const provider = reactive({ username: '', api_key: '' })
const testPhone = ref('')
const optPhone = ref('')

function message(e: unknown): string {
  return e instanceof ApiError || e instanceof Error ? e.message : String(e)
}

async function loadMessages() {
  const q = new URLSearchParams()
  for (const [k, v] of Object.entries(filter)) if (v) q.set(k, v)
  messages.value = await api<Message[]>('GET', `/sms/messages${q.toString() ? `?${q.toString()}` : ''}`)
}

async function load() {
  try {
    overview.value = await api<Overview>('GET', '/sms/settings')
    const s = overview.value.settings
    if (s) Object.assign(form, { ...s, sender_id: s.sender_id ?? '' })
    await loadMessages()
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
const resend = (m: Message) => {
  const risky = m.last_error === 'provider'
  if (risky && !window.confirm('The provider gave no clear answer, so this message may already have been delivered. Send it again anyway?')) return Promise.resolve()
  return act(() => api('POST', `/sms/messages/${m.id}/resend`, { confirm_possible_duplicate: risky }), 'Queued to send again.')
}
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
    <TabBar :tabs="tabs" :model-value="tab" label="SMS sections" @update:model-value="setTab" />

    <div v-if="overview" v-show="tab === 'messages'" class="card">
      <div class="card-header"><h2>Activity</h2></div>
      <div class="card-content form-grid">
        <p>Sent today: <strong>{{ overview.sent_today }}</strong></p>
        <p>Sent this month: <strong>{{ overview.sent_this_month }}</strong></p>
        <p>Waiting: <strong>{{ overview.queued }}</strong></p>
        <p>Failed (30 days): <strong>{{ overview.failed_30_days }}</strong></p>
        <p v-if="overview.source === 'platform'">Texts are sent by the platform for you.</p>
        <p v-if="overview.credits !== null">Credits left: <strong>{{ overview.credits }}</strong></p>
      </div>
    </div>

    <form v-show="tab === 'settings'" class="card" @submit.prevent="save">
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

    <form v-show="tab === 'settings'" class="card" @submit.prevent="save">
      <div class="card-header">
        <h2>Reminders</h2>
        <p class="description">Sent between 8am and 8pm, once per invoice or expiry date, and not sent if the customer has paid or renewed by then. They use up to 80% of the daily limit.</p>
      </div>
      <div class="card-content form-grid">
        <label class="check"><input v-model="form.invoice_due_enabled" type="checkbox" :disabled="!canManage" /> Invoice due soon</label>
        <div class="field"><label for="sms-due-days">Days before the due date</label><input id="sms-due-days" v-model.number="form.due_days_before" class="input" type="number" min="1" max="14" :disabled="!canManage" /></div>
        <label class="check"><input v-model="form.invoice_overdue_enabled" type="checkbox" :disabled="!canManage" /> Invoice overdue</label>
        <div class="field"><label for="sms-overdue-days">Days after the due date</label><input id="sms-overdue-days" v-model.number="form.overdue_days_after" class="input" type="number" min="1" max="30" :disabled="!canManage" /></div>
        <label class="check"><input v-model="form.expiry_enabled" type="checkbox" :disabled="!canManage" /> Plan about to end</label>
        <div class="field"><label for="sms-expiry-days">Days before the plan ends</label><input id="sms-expiry-days" v-model.number="form.expiry_days_before" class="input" type="number" min="1" max="14" :disabled="!canManage" /></div>
        <div v-if="canManage" class="actions"><button class="btn" type="submit" :disabled="busy">Save reminders</button></div>
      </div>
    </form>

    <form v-if="canManage" v-show="tab === 'provider'" class="card" @submit.prevent="saveProvider">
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

    <form v-if="canManage" v-show="tab === 'provider'" class="card" @submit.prevent="sendTest">
      <div class="card-header"><h2>Send a test message</h2></div>
      <div class="card-content form-grid">
        <div class="field"><label for="sms-test">Phone number</label><input id="sms-test" v-model="testPhone" class="input" inputmode="tel" placeholder="0712 345 678" required /></div>
        <div class="actions"><button class="btn" type="submit" :disabled="busy">Send test</button></div>
      </div>
    </form>

    <div v-if="overview" v-show="tab === 'messages'" class="card">
      <div class="card-header"><h2>Messages</h2><p class="description">Last 90 days, newest first. Message text is never shown here.</p></div>
      <div class="card-content">
        <form class="filters" @submit.prevent="loadMessages">
          <div class="field"><label for="f-state">Status</label>
            <select id="f-state" v-model="filter.state" class="input">
              <option value="">All</option><option value="failed">Failed</option><option value="queued">Pending</option><option value="sent">Sent</option><option value="skipped">Not sent</option>
            </select></div>
          <div class="field"><label for="f-kind">Type</label>
            <select id="f-kind" v-model="filter.kind" class="input">
              <option value="">All</option><option value="payment_receipt">Payment receipt</option><option value="hotspot_pass">Hotspot pass</option><option value="invoice_due">Invoice due</option><option value="invoice_overdue">Invoice overdue</option><option value="subscription_expiry">Plan expiry</option><option value="test">Test</option>
            </select></div>
          <div class="field"><label for="f-from">From</label><input id="f-from" v-model="filter.from" class="input" type="date" /></div>
          <div class="field"><label for="f-to">To</label><input id="f-to" v-model="filter.to" class="input" type="date" /></div>
          <div class="actions"><button class="btn" type="submit" :disabled="busy">Apply</button></div>
        </form>
        <p v-if="!messages.length" class="description">No messages match.</p>
        <div v-else class="table-scroll">
          <table class="table">
            <thead><tr><th>Created</th><th>Type</th><th>Phone</th><th>Status</th><th>Tries</th><th>Reason</th><th></th></tr></thead>
            <tbody>
              <tr v-for="m in messages" :key="m.id">
                <td>{{ m.created_at.replace('T', ' ').slice(0, 16) }}</td>
                <td>{{ kindLabel(m.kind) }}</td>
                <td>{{ m.phone }}</td>
                <td>{{ stateLabel(m.state) }}<span v-if="m.resends"> (sent again {{ m.resends }}x)</span></td>
                <td>{{ m.attempts }}</td>
                <td>{{ reason(m) }}</td>
                <td><button v-if="canResend && m.can_resend" class="btn btn-outline" type="button" :disabled="busy" @click="resend(m)">Send again</button></td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div v-if="canManage" v-show="tab === 'blocked'" class="card">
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
.stack { display: flex; flex-direction: column; gap: 10px; }
.check { display: flex; gap: 8px; align-items: center; }
.filters { display: flex; flex-wrap: wrap; gap: 12px; align-items: flex-end; margin-bottom: 12px; }
.table-scroll { overflow-x: auto; }
</style>
