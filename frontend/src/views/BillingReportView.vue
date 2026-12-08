<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import { api, formatKes, type BillingReport } from '../api'
import { session } from '../session'

function isoDay(date: Date): string {
  const y = date.getFullYear()
  const m = String(date.getMonth() + 1).padStart(2, '0')
  const d = String(date.getDate()).padStart(2, '0')
  return `${y}-${m}-${d}`
}

const now = new Date()
const from = ref(isoDay(new Date(now.getFullYear(), now.getMonth(), 1)))
const to = ref(isoDay(now))
const report = ref<BillingReport | null>(null)
const loading = ref(false)
const error = ref('')
let generation = 0

async function load() {
  const current = ++generation
  loading.value = true
  error.value = ''
  try {
    const result = await api<BillingReport>('GET', `/reports/billing?from=${from.value}&to=${to.value}`)
    if (generation === current) report.value = result
  } catch (e) {
    if (generation === current) {
      report.value = null
      error.value = e instanceof Error ? e.message : String(e)
    }
  } finally {
    if (generation === current) loading.value = false
  }
}

onMounted(load)
watch(() => session.me?.active_tenant?.id, () => { void load() })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Billing report</h1>
        <p class="description">Revenue is counted when an invoice is paid from the wallet. Refunds and reversed payments are taken off in the period they happen. Days are this ISP's own days.</p>
      </div>
    </div>
    <form class="card" @submit.prevent="load">
      <div class="card-content form-grid">
        <div class="field"><label for="r-from">From</label><input id="r-from" v-model="from" class="input" type="date" required /></div>
        <div class="field"><label for="r-to">To (included)</label><input id="r-to" v-model="to" class="input" type="date" required /></div>
        <button class="btn" type="submit" :disabled="loading">{{ loading ? 'Loading…' : 'Show report' }}</button>
      </div>
    </form>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div v-if="report" class="card card-flush">
      <div class="table-wrap">
        <table>
          <tbody>
            <tr><th scope="row">Revenue</th><td>{{ formatKes(report.revenue_minor) }}</td></tr>
            <tr><th scope="row">Tax collected</th><td>{{ formatKes(report.tax_minor) }}</td></tr>
            <tr><th scope="row">Received in cash</th><td>{{ formatKes(report.cash_minor) }}</td></tr>
            <tr><th scope="row">Received by M-Pesa</th><td>{{ formatKes(report.mpesa_minor) }}</td></tr>
            <tr><th scope="row">Received by bank</th><td>{{ formatKes(report.bank_minor) }}</td></tr>
            <tr><th scope="row">Refunded to wallets</th><td>{{ formatKes(report.refunds_minor) }}</td></tr>
            <tr><th scope="row">Invoices issued</th><td>{{ report.invoices_issued }}</td></tr>
            <tr><th scope="row">Held in customer wallets (now)</th><td>{{ formatKes(report.wallet_liability_minor) }}</td></tr>
            <tr><th scope="row">Unpaid invoices (now)</th><td>{{ report.outstanding_invoices }} · {{ formatKes(report.outstanding_minor) }}</td></tr>
          </tbody>
        </table>
      </div>
    </div>
  </div>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 16px; }
</style>
