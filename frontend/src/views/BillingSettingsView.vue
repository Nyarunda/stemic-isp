<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { api, formatKes, parseKes, type BillingSettings } from '../api'
import { can, session } from '../session'

const loading = ref(true)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const canEdit = computed(() => can('tenant.manage'))
const isOwner = computed(() => session.me?.active_tenant?.role === 'owner')
const form = reactive({
  invoice_lead_days: '5', max_prepaid_periods: '12', finance_limit: '0', auto_suspend: '',
  time_zone: 'Africa/Nairobi', tax_mode: 'none', tax_rate: '0', tax_name: 'VAT', tax_registration: '',
})

function fill(s: BillingSettings) {
  Object.assign(form, {
    invoice_lead_days: String(s.invoice_lead_days),
    max_prepaid_periods: String(s.max_prepaid_periods),
    finance_limit: (s.finance_adjust_limit_minor / 100).toFixed(2),
    auto_suspend: s.auto_suspend_days === null ? '' : String(s.auto_suspend_days),
    time_zone: s.time_zone,
    tax_mode: s.tax_mode,
    tax_rate: (s.tax_rate_bp / 100).toFixed(2),
    tax_name: s.tax_name,
    tax_registration: s.tax_registration,
  })
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    fill(await api<BillingSettings>('GET', '/billing/settings'))
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function toWhole(text: string): number | null {
  return /^\d{1,4}$/.test(text.trim()) ? Number(text.trim()) : null
}

/** Percent such as "16" or "16.5" as basis points, or null. */
function toBasisPoints(text: string): number | null {
  const m = /^(\d{1,2})(?:\.(\d{1,2}))?$/.exec(text.trim())
  if (!m) return null
  return Number(m[1]) * 100 + Number((m[2] ?? '').padEnd(2, '0') || '0')
}

async function save() {
  if (busy.value) return
  const lead = toWhole(form.invoice_lead_days)
  const prepaid = toWhole(form.max_prepaid_periods)
  const limit = parseKes(form.finance_limit)
  const rate = form.tax_mode === 'none' ? 0 : toBasisPoints(form.tax_rate)
  const suspend = form.auto_suspend.trim() === '' ? null : toWhole(form.auto_suspend)
  if (lead === null || prepaid === null || limit === null || rate === null || (form.auto_suspend.trim() !== '' && suspend === null)) {
    error.value = 'Check the numbers: whole days and periods, amounts like 1500 or 1500.50, tax as a percentage.'
    return
  }
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    const saved = await api<BillingSettings>('PUT', '/billing/settings', {
      invoice_lead_days: lead, max_prepaid_periods: prepaid, finance_adjust_limit_minor: limit,
      auto_suspend_days: suspend, time_zone: form.time_zone.trim(), tax_mode: form.tax_mode,
      tax_rate_bp: rate, tax_name: form.tax_name.trim(), tax_registration: form.tax_registration.trim(),
    })
    if (session.me?.active_tenant?.id !== tenantId) return
    fill(saved)
    notice.value = 'Billing settings saved. They apply to invoices issued from now on.'
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

onMounted(load)
watch(() => session.me?.active_tenant?.id, () => { notice.value = ''; void load() })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Billing settings</h1>
        <p class="description">Invoice timing, suspension, tax and approval limits for this ISP. Changes apply to invoices issued from now on; invoices already issued keep their tax and plan.</p>
      </div>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="loading" class="empty">Loading…</p>
    <form v-else class="stack" @submit.prevent="save">
      <div class="card">
        <div class="card-header"><h2>Invoices and suspension</h2></div>
        <div class="card-content form-grid">
          <div class="field"><label for="b-lead">Issue renewal invoice (days before service ends)</label><input id="b-lead" v-model="form.invoice_lead_days" class="input" inputmode="numeric" :disabled="!canEdit" /></div>
          <div class="field"><label for="b-prepaid">Most periods a customer can prepay</label><input id="b-prepaid" v-model="form.max_prepaid_periods" class="input" inputmode="numeric" :disabled="!canEdit" /></div>
          <div class="field"><label for="b-suspend">Suspend for non-payment (days after grace; blank = never)</label><input id="b-suspend" v-model="form.auto_suspend" class="input" inputmode="numeric" placeholder="Never" :disabled="!canEdit" /></div>
        </div>
      </div>
      <div class="card">
        <div class="card-header">
          <h2>Tax and limits</h2>
          <p class="description">{{ isOwner ? 'You are the owner and can change these.' : 'Only the ISP owner can change tax, the approval limit and the time zone.' }}</p>
        </div>
        <div class="card-content form-grid">
          <div class="field">
            <label for="b-mode">Tax</label>
            <select id="b-mode" v-model="form.tax_mode" class="input" :disabled="!isOwner">
              <option value="none">No tax</option>
              <option value="inclusive">Prices include tax</option>
              <option value="exclusive">Tax added to prices</option>
            </select>
          </div>
          <div class="field"><label for="b-rate">Tax rate (%)</label><input id="b-rate" v-model="form.tax_rate" class="input" inputmode="decimal" :disabled="!isOwner || form.tax_mode === 'none'" /></div>
          <div class="field"><label for="b-name">Tax name</label><input id="b-name" v-model="form.tax_name" class="input" maxlength="30" :disabled="!isOwner" /></div>
          <div class="field"><label for="b-reg">Tax registration number</label><input id="b-reg" v-model="form.tax_registration" class="input" maxlength="50" :disabled="!isOwner" /></div>
          <div class="field"><label for="b-limit">Staff credit and refund limit (KES, above this needs the owner)</label><input id="b-limit" v-model="form.finance_limit" class="input" inputmode="decimal" :disabled="!isOwner" /></div>
          <div class="field"><label for="b-zone">Time zone</label><input id="b-zone" v-model="form.time_zone" class="input" maxlength="64" :disabled="!isOwner" /><span class="cell-secondary">Cannot change after the first invoice is issued.</span></div>
        </div>
      </div>
      <div v-if="canEdit" class="actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save settings' }}</button>
        <span class="cell-secondary">Limit shown as {{ formatKes(parseKes(form.finance_limit) ?? 0) }}.</span>
      </div>
    </form>
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 16px; }
</style>
