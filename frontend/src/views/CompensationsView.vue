<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { ApiError, api, formatTime, type Plan } from '../api'
import AppDialog from '../components/AppDialog.vue'
import Empty from '../components/Empty.vue'
import { can } from '../session'
import { notify } from '../ui'

// Wallet credits for customers hit by an outage. The window shows who is covered before any money moves.
type Row = {
  id: string; reason: string; scope_kind: string; scope_value: string; amount_minor: number
  customers_count: number; total_minor: number; created_by: string | null; created_at: string
}
type Preview = { count: number; amount_minor: number; total_minor: number; sample: { id: string; name: string; account_number: string }[] }
const rows = ref<Row[]>([])
const plans = ref<Plan[]>([])
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const dialog = ref(false)
const preview = ref<Preview | null>(null)
const form = reactive({ kind: 'site' as 'site' | 'plan', site: '', plan_id: '', amount: '', reason: '' })
const canApply = computed(() => can('wallet.adjust'))
const money = (minor: number) => `KES ${(minor / 100).toLocaleString('en-KE', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`
const amountMinor = computed(() => Math.round(Number(form.amount) * 100))
const ready = computed(() =>
  amountMinor.value > 0 && (form.kind === 'site' ? form.site.trim() !== '' : form.plan_id !== ''),
)
const scope = () => (form.kind === 'site' ? { kind: 'site', site: form.site.trim() } : { kind: 'plan', plan_id: form.plan_id })
const scopeLabel = (r: Row) => (r.scope_kind === 'site' ? `Site: ${r.scope_value}` : r.scope_kind === 'plan' ? `Plan: ${plans.value.find((p) => p.id === r.scope_value)?.name ?? 'removed plan'}` : 'Chosen customers')

async function load() {
  loading.value = true
  try {
    rows.value = await api<Row[]>('GET', '/compensations')
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    loading.value = false
  }
}
async function openNew() {
  form.kind = 'site'; form.site = ''; form.plan_id = ''; form.amount = ''; form.reason = ''
  preview.value = null
  error.value = ''
  dialog.value = true
  await loadPlans()
}
function changed() { preview.value = null }
async function check() {
  if (busy.value || !ready.value) return
  busy.value = true
  error.value = ''
  try {
    preview.value = await api<Preview>('POST', '/compensations/preview', { scope: scope(), amount_minor: amountMinor.value })
  } catch (e) {
    preview.value = null
    error.value = e instanceof ApiError ? e.message : 'Could not preview this credit'
  } finally {
    busy.value = false
  }
}
async function apply() {
  if (busy.value || !preview.value || !form.reason.trim()) return
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/compensations', {
      scope: scope(), amount_minor: amountMinor.value, reason: form.reason.trim(),
      expected_count: preview.value.count, idempotency_key: crypto.randomUUID(),
    })
    dialog.value = false
    notify('success', 'created')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not apply this credit'
  } finally {
    busy.value = false
  }
}
async function loadPlans() {
  if (plans.value.length) return
  try { plans.value = await api<Plan[]>('GET', '/plans') } catch { /* plan names fall back to a generic label */ }
}
onMounted(() => { load(); if (can('plans.read')) loadPlans() })
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Outage credits</h1>
        <p class="muted">Credit the wallets of customers affected by an outage. You see who is covered first. Each credit appears in the customer's wallet history, and a credit cannot be applied twice.</p>
      </div>
      <button v-if="canApply" class="btn" type="button" @click="openNew">New credit</button>
    </div>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="rows.length">
          <thead><tr><th>When</th><th>Who</th><th>Reason</th><th>Each</th><th>Customers</th><th>Total</th><th>By</th></tr></thead>
          <tbody>
            <tr v-for="r in rows" :key="r.id">
              <td>{{ formatTime(r.created_at) }}</td>
              <td>{{ scopeLabel(r) }}</td>
              <td>{{ r.reason }}</td>
              <td>{{ money(r.amount_minor) }}</td>
              <td>{{ r.customers_count }}</td>
              <td>{{ money(r.total_minor) }}</td>
              <td>{{ r.created_by ?? '—' }}</td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" text="No outage credits yet." />
      </div>
    </div>

    <AppDialog v-if="dialog" title="New outage credit" :busy="busy" @close="dialog = false">
      <form class="dialog-form" aria-label="New outage credit" @submit.prevent="preview ? apply() : check()">
        <div class="field">
          <label for="comp-kind">Who was affected</label>
          <select id="comp-kind" v-model="form.kind" class="input" @change="changed">
            <option value="site">Everyone at a site</option>
            <option value="plan">Everyone on a plan</option>
          </select>
        </div>
        <div v-if="form.kind === 'site'" class="field">
          <label for="comp-site">Site name</label>
          <input id="comp-site" v-model="form.site" class="input" maxlength="100" required @input="changed" />
        </div>
        <div v-else class="field">
          <label for="comp-plan">Plan</label>
          <select id="comp-plan" v-model="form.plan_id" class="input" required @change="changed">
            <option value="" disabled>Choose a plan</option>
            <option v-for="p in plans" :key="p.id" :value="p.id">{{ p.name }}</option>
          </select>
        </div>
        <div class="field">
          <label for="comp-amount">Credit each (KES)</label>
          <input id="comp-amount" v-model="form.amount" class="input" inputmode="decimal" required @input="changed" />
        </div>
        <div class="field">
          <label for="comp-reason">Reason</label>
          <input id="comp-reason" v-model="form.reason" class="input" minlength="3" maxlength="150" required />
        </div>
        <div v-if="preview" class="hint span-2">
          <strong>{{ preview.count }}</strong> customer(s) will each get {{ money(preview.amount_minor) }}, {{ money(preview.total_minor) }} in total.
          <span v-if="preview.sample.length">
            Including {{ preview.sample.map((s) => `${s.name} (${s.account_number})`).join(', ') }}<span v-if="preview.count > preview.sample.length"> and others</span>.
          </span>
        </div>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = false">Cancel</button>
          <button v-if="!preview" class="btn" type="submit" :disabled="busy || !ready">Preview</button>
          <button v-else class="btn" type="submit" :disabled="busy || form.reason.trim().length < 3">
            Credit {{ preview.count }} customer(s) {{ money(preview.total_minor) }}
          </button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>
