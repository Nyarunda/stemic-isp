<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { api, formatKes, type BillingReport, type HotspotPlanSales, type VoucherReport } from '../api'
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
const hotspot = ref<HotspotPlanSales[]>([])
const vouchers = ref<VoucherReport | null>(null)
const hotspotTotal = computed(() => hotspot.value.reduce((sum, row) => ({
  passes: sum.passes + row.passes, gross: sum.gross + row.gross_minor, net: sum.net + row.net_minor, tax: sum.tax + row.tax_minor,
}), { passes: 0, gross: 0, net: 0, tax: 0 }))
const loading = ref(false)
const error = ref('')
let generation = 0

async function load() {
  const current = ++generation
  loading.value = true
  error.value = ''
  try {
    const range = `from=${from.value}&to=${to.value}`
    const [result, sold, voucherReport] = await Promise.all([
      api<BillingReport>('GET', `/reports/billing?${range}`),
      api<HotspotPlanSales[]>('GET', `/reports/billing/hotspot-by-plan?${range}`),
      api<VoucherReport>('GET', `/reports/billing/vouchers?${range}`),
    ])
    if (generation === current) { report.value = result; hotspot.value = sold; vouchers.value = voucherReport }
  } catch (e) {
    if (generation === current) {
      report.value = null
      hotspot.value = []
      vouchers.value = null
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
    <div v-if="report" class="card card-flush">
      <div class="card-header">
        <h2>Hotspot sales by plan</h2>
        <p class="description">Passes paid for in this range, as booked at payment. Reversals and refunds are in the figures above.</p>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Plan</th><th>Passes</th><th>Sales (with tax)</th><th>Excluding tax</th><th>Tax</th></tr></thead>
          <tbody>
            <tr v-for="row in hotspot" :key="row.plan_id">
              <td>{{ row.plan_name }}</td><td>{{ row.passes }}</td><td>{{ formatKes(row.gross_minor) }}</td><td>{{ formatKes(row.net_minor) }}</td><td>{{ formatKes(row.tax_minor) }}</td>
            </tr>
            <tr v-if="hotspot.length">
              <th scope="row">Total</th><th>{{ hotspotTotal.passes }}</th><th>{{ formatKes(hotspotTotal.gross) }}</th><th>{{ formatKes(hotspotTotal.net) }}</th><th>{{ formatKes(hotspotTotal.tax) }}</th>
            </tr>
          </tbody>
        </table>
        <p v-if="!hotspot.length" class="empty">No hotspot passes were sold in this range.</p>
      </div>
    </div>
    <div v-if="vouchers" class="card card-flush" data-testid="voucher-report">
      <div class="card-header">
        <h2>Agent vouchers</h2>
        <p class="description">Sales are agent money held as deferred revenue. Revenue is recognised when a voucher is redeemed (already inside Revenue above) or, if it expires unused, as breakage income (not inside Revenue above, and without tax). Voided vouchers are refunded to the agent's float and are neither. Do not add the first two.</p>
      </div>
      <div class="table-wrap">
        <table>
          <tbody>
            <tr><th scope="row">Vouchers sold</th><td>{{ vouchers.sold_vouchers }} · {{ formatKes(vouchers.sales_minor) }}</td></tr>
            <tr><th scope="row">Redeemed</th><td>{{ vouchers.redeemed_vouchers }} · {{ formatKes(vouchers.released_minor) }} released from deferred revenue</td></tr>
            <tr><th scope="row">Redemption revenue (excluding tax)</th><td>{{ formatKes(vouchers.redeemed_net_minor) }}</td></tr>
            <tr><th scope="row">Tax on redemptions</th><td>{{ formatKes(vouchers.redeemed_tax_minor) }}</td></tr>
            <tr><th scope="row">Agent commission</th><td>{{ formatKes(vouchers.commission_minor) }}</td></tr>
            <tr><th scope="row">Expired unredeemed</th><td>{{ vouchers.expired_vouchers }}</td></tr>
            <tr><th scope="row">Breakage income</th><td>{{ formatKes(vouchers.breakage_minor) }}</td></tr>
            <tr><th scope="row">Voided and refunded to agents</th><td>{{ vouchers.voided_vouchers }} · {{ formatKes(vouchers.voided_minor) }} (not revenue)</td></tr>
            <tr><th scope="row">Voucher revenue recognised</th><td>{{ formatKes(vouchers.recognised_minor) }}</td></tr>
            <tr><th scope="row">Deferred revenue outstanding (now)</th><td>{{ formatKes(vouchers.deferred_minor) }}</td></tr>
            <tr><th scope="row">Reconciliation</th><td>{{ vouchers.reconciled ? 'Books agree with vouchers' : 'Books and vouchers differ — investigate' }}</td></tr>
          </tbody>
        </table>
      </div>
    </div>
  </div>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 16px; }
</style>
