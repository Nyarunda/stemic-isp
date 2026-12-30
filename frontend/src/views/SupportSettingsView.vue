<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { api } from '../api'
import { can, session } from '../session'
import { notify } from '../ui'
import TabBar from '../components/TabBar.vue'
import { useTab } from '../tabs'
import { copyText, type SupportSettings } from '../support'
import AppDialog from '../components/AppDialog.vue'
import { label, minutesText, type SlaSettings } from '../tickets'

// Staff switches for the public customer support page. Both are off by default.
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const info = ref<SupportSettings | null>(null)
const form = reactive({ public_enabled: false, sms_daily_budget: 0 })
const canEdit = computed(() => can('tickets.settings'))
// The ISP's own address when the platform has handed one out, otherwise the address in use.
const origin = ref(window.location.origin)
const link = computed(() => info.value?.slug ? `${origin.value}/support/${info.value.slug}` : '')
async function loadAddress() {
  try {
    const a = await api<{ origin: string | null }>('GET', '/address')
    if (a.origin) origin.value = a.origin
  } catch { /* keep the address in use */ }
}

async function load() {
  loading.value = true; error.value = ''
  void loadAddress()
  try {
    const data = await api<SupportSettings>('GET', '/tickets/portal-settings')
    info.value = data
    form.public_enabled = data.public_enabled
    form.sms_daily_budget = data.sms_daily_budget
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally { loading.value = false }
}

async function save() {
  if (busy.value || !canEdit.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true; error.value = ''
  try {
    const saved = await api<SupportSettings>('PUT', '/tickets/portal-settings', {
      public_enabled: form.public_enabled, sms_daily_budget: Math.trunc(Number(form.sms_daily_budget) || 0),
    })
    if (session.me?.active_tenant?.id !== tenantId) return
    info.value = saved
    form.public_enabled = saved.public_enabled
    form.sms_daily_budget = saved.sms_daily_budget
    notify('success', 'saved')
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally { busy.value = false }
}

// Response targets, the escalation contact and the SLA report.
const sla = ref<SlaSettings | null>(null)
const slaDialog = ref(false)
const slaBusy = ref(false)
const slaError = ref('')
const slaForm = reactive<{ rows: { priority: string; first: number; resolve: number }[]; phone: string; incidentTickets: boolean }>({ rows: [], phone: '', incidentTickets: true })
const today = new Date().toISOString().slice(0, 10)
const report = reactive({ from: today.slice(0, 8) + '01', to: today })
const reportHref = computed(() => `/api/reports/export/sla?from=${report.from}&to=${report.to}`)

async function loadSla() {
  if (!canEdit.value) { sla.value = null; return }
  try { sla.value = await api<SlaSettings>('GET', '/tickets/sla') } catch (e) { error.value = e instanceof Error ? e.message : String(e) }
}
function openSla() {
  if (!sla.value) return
  slaError.value = ''
  slaForm.rows = sla.value.targets.map(t => ({ priority: t.priority, first: t.first_response_minutes, resolve: t.resolution_minutes }))
  slaForm.phone = sla.value.escalation_phone ?? ''
  slaForm.incidentTickets = sla.value.incident_tickets
  slaDialog.value = true
}
async function saveSla() {
  if (slaBusy.value || !canEdit.value) return
  const tenantId = session.me?.active_tenant?.id
  slaBusy.value = true; slaError.value = ''
  try {
    const saved = await api<SlaSettings>('PUT', '/tickets/sla', {
      targets: slaForm.rows.map(r => ({ priority: r.priority, first_response_minutes: Math.trunc(Number(r.first) || 0), resolution_minutes: Math.trunc(Number(r.resolve) || 0) })),
      escalation_phone: slaForm.phone.trim() || null,
      incident_tickets: slaForm.incidentTickets,
    })
    if (session.me?.active_tenant?.id !== tenantId) return
    sla.value = saved
    slaDialog.value = false
    notify('success', 'saved')
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) slaError.value = e instanceof Error ? e.message : String(e)
  } finally { slaBusy.value = false }
}

onMounted(() => { void load(); void loadSla() })
watch(() => session.me?.active_tenant?.id, () => { void load(); void loadSla() })
const tabList = [{ key: 'page', label: 'Support page' }, { key: 'targets', label: 'Response targets' }]
const { tab, setTab } = useTab(() => tabList.map((t) => t.key))
</script>

<template>
  <div v-if="can('tickets.read')" class="stack">
    <div class="page-header">
      <div>
        <h1>Customer support page</h1>
        <p class="description">A public page where customers verify their mobile number by text message, report a problem and follow its progress. It never shows other customers' information.</p>
      </div>
    </div>
    <TabBar :tabs="tabList" :model-value="tab" label="Support settings sections" @update:model-value="setTab" />
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="loading && tab === 'page'" class="empty">Loading…</p>
    <form v-else-if="info && tab === 'page'" class="card" @submit.prevent="save">
      <div class="card-content form-grid">
        <div class="field"><label><input v-model="form.public_enabled" type="checkbox" :disabled="!canEdit" /> Customer support page is on</label></div>
        <div class="field">
          <label for="ss-budget">Verification texts per day (0 to {{ info.max_sms_daily_budget }})</label>
          <input id="ss-budget" v-model.number="form.sms_daily_budget" class="input" type="number" min="0" :max="info.max_sms_daily_budget" step="1" :disabled="!canEdit" />
          <p class="cell-secondary">Each customer needs one text to verify. These texts are counted separately from your reminders and receipts. At 0 customers cannot verify, so they cannot open requests online.</p>
        </div>
        <p v-if="!info.sms_available" class="cell-secondary" role="note">Text messaging is not enabled on this platform yet, so verification will stay unavailable.</p>
        <div v-if="canEdit" class="actions"><button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button></div>
      </div>
      <div v-if="link" class="card-content">
        <p class="cell-secondary">Page address: <span class="mono">{{ link }}</span> <button class="btn btn-ghost btn-sm" type="button" @click="copyText(link)">Copy</button></p>
        <p class="cell-secondary">The page name, care number and notice come from your hotspot portal settings.</p>
      </div>
    </form>

    <div v-if="tab === 'targets'" class="card">
      <div class="card-header"><h2>Response targets</h2><p class="description">How quickly each kind of ticket should get a first reply and be resolved. Time spent waiting for the customer does not count. Late tickets are flagged; far past the target, the escalation contact gets a text with the ticket number.</p></div>
      <div v-if="sla" class="card-content">
        <div class="table-wrap"><table>
          <thead><tr><th>Priority</th><th>First reply within</th><th>Resolved within</th></tr></thead>
          <tbody><tr v-for="t in sla.targets" :key="t.priority"><td>{{ label(t.priority) }}</td><td>{{ minutesText(t.first_response_minutes) }}</td><td>{{ minutesText(t.resolution_minutes) }}</td></tr></tbody>
        </table></div>
        <p class="cell-secondary">Escalation contact: {{ sla.escalation_phone ? 'set' : 'not set' }}</p>
        <div class="actions"><button class="btn" type="button" @click="openSla">Edit targets</button></div>
      </div>
      <p v-else-if="!canEdit" class="card-content cell-secondary">Only people who manage support settings can see or change the targets.</p>
      <div class="card-content form-grid">
        <div class="field"><label for="sla-from">Report from</label><input id="sla-from" v-model="report.from" class="input" type="date" /></div>
        <div class="field"><label for="sla-to">Report to</label><input id="sla-to" v-model="report.to" class="input" type="date" /></div>
        <div class="actions"><a class="btn btn-outline" :href="reportHref" download>Download SLA report (CSV)</a></div>
      </div>
    </div>

    <AppDialog v-if="slaDialog" title="Response targets" :busy="slaBusy" @close="slaDialog = false">
      <form class="dialog-form" aria-label="Response targets" @submit.prevent="saveSla">
        <p v-if="slaError" class="error-text span-2" role="alert">{{ slaError }}</p>
        <template v-for="(r, i) in slaForm.rows" :key="r.priority">
          <div class="field"><label :for="'sla-f' + i">{{ label(r.priority) }}: first reply (minutes)</label><input :id="'sla-f' + i" v-model.number="r.first" class="input" type="number" min="5" max="129600" required /><p class="hint">{{ minutesText(Number(r.first) || 0) }}</p></div>
          <div class="field"><label :for="'sla-r' + i">{{ label(r.priority) }}: resolved (minutes)</label><input :id="'sla-r' + i" v-model.number="r.resolve" class="input" type="number" min="5" max="129600" required /><p class="hint">{{ minutesText(Number(r.resolve) || 0) }}</p></div>
        </template>
        <div class="field span-2"><label for="sla-phone">Escalation contact phone (optional)</label><input id="sla-phone" v-model="slaForm.phone" class="input" inputmode="tel" autocomplete="off" placeholder="0712 345 678" /><p class="hint">Gets one text per late ticket, with the ticket number only. Needs SMS switched on for your ISP.</p></div>
        <div class="field span-2"><label><input v-model="slaForm.incidentTickets" type="checkbox" /> Open a ticket automatically when a router has an incident</label></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="slaBusy">{{ slaBusy ? 'Saving…' : 'Save targets' }}</button>
          <button class="btn btn-outline" type="button" :disabled="slaBusy" @click="slaDialog = false">Cancel</button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>
