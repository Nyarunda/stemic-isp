<script setup lang="ts">
import TabBar from '../components/TabBar.vue'
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, formatKes, type BillingReport, type DailyCollection, type HotspotPlanSales, type MpesaReport, type VoucherReport } from '../api'
import { session } from '../session'

function isoDay(date: Date): string {
  const y = date.getFullYear()
  const m = String(date.getMonth() + 1).padStart(2, '0')
  const d = String(date.getDate()).padStart(2, '0')
  return `${y}-${m}-${d}`
}

const route = useRoute()
const router = useRouter()
type Tab = 'billing' | 'daily' | 'hotspot' | 'vouchers' | 'mpesa'
const tabs: { key: Tab; label: string }[] = [
  { key: 'billing', label: 'Billing' }, { key: 'daily', label: 'Daily collections' }, { key: 'hotspot', label: 'Hotspot sales' },
  { key: 'vouchers', label: 'Agent vouchers' }, { key: 'mpesa', label: 'M-Pesa' },
]
const tab = computed<Tab>(() => tabs.find((t) => t.key === route.query.tab)?.key ?? 'billing')
function setTab(next: Tab) { void router.replace({ path: route.path, query: next === 'billing' ? {} : { tab: next } }) }
const environment = ref<'production' | 'sandbox'>('production')
const mpesa = ref<MpesaReport | null>(null)
const exportHref = computed(() => `/api/reports/export/${tab.value}?from=${from.value}&to=${to.value}` + (tab.value === 'mpesa' ? `&environment=${environment.value}` : ''))
const now = new Date()
const from = ref(isoDay(new Date(now.getFullYear(), now.getMonth(), 1)))
const to = ref(isoDay(now))
const report = ref<BillingReport | null>(null)
const hotspot = ref<HotspotPlanSales[]>([])
const daily = ref<DailyCollection[]>([])
const dayTotal = (d: DailyCollection) => d.cash_minor + d.mpesa_minor + d.bank_minor
const dailyMax = computed(() => Math.max(1, ...daily.value.map(dayTotal)))
const dailySum = computed(() => daily.value.reduce((s, d) => ({ cash: s.cash + d.cash_minor, mpesa: s.mpesa + d.mpesa_minor, bank: s.bank + d.bank_minor }), { cash: 0, mpesa: 0, bank: 0 }))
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
    const [result, sold, voucherReport, mpesaReport, dailyRows] = await Promise.all([
      api<BillingReport>('GET', `/reports/billing?${range}`),
      api<HotspotPlanSales[]>('GET', `/reports/billing/hotspot-by-plan?${range}`),
      api<VoucherReport>('GET', `/reports/billing/vouchers?${range}`),
      api<MpesaReport>('GET', `/reports/mpesa?${range}&environment=${environment.value}`),
      api<DailyCollection[]>('GET', `/reports/billing/daily?${range}`),
    ])
    if (generation === current) { report.value = result; hotspot.value = sold; vouchers.value = voucherReport; mpesa.value = mpesaReport; daily.value = dailyRows }
  } catch (e) {
    if (generation === current) {
      report.value = null
      hotspot.value = []
      daily.value = []
      vouchers.value = null
      mpesa.value = null
      error.value = e instanceof Error ? e.message : String(e)
    }
  } finally {
    if (generation === current) loading.value = false
  }
}

onMounted(load)
watch(() => session.me?.active_tenant?.id, () => { void load() })
watch(environment, () => { void load() })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Reports</h1>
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
    <div class="bar">
      <TabBar :tabs="tabs" :model-value="tab" label="Reports" @update:model-value="(k) => setTab(k as Tab)" />
      <div class="bar-actions">
        <select v-if="tab === 'mpesa'" v-model="environment" class="input" aria-label="M-Pesa environment"><option value="production">Production</option><option value="sandbox">Sandbox</option></select>
        <a v-if="tab !== 'daily'" class="btn btn-outline btn-sm" :href="exportHref" download>Download CSV</a>
      </div>
    </div>
    <div v-if="report && tab === 'billing'" class="card card-flush">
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
    <div v-if="report && tab === 'daily'" class="card card-flush">
      <div class="card-header">
        <h2>Daily collections</h2>
        <p class="description">Money received each day, by where it went, after reversals. The bar shows the day's total against the busiest day.</p>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Day</th><th>Cash</th><th>M-Pesa</th><th>Bank</th><th>Total</th><th><span class="sr-only">Share of busiest day</span></th></tr></thead>
          <tbody>
            <tr v-for="d in daily" :key="d.day">
              <td>{{ d.day }}</td><td>{{ formatKes(d.cash_minor) }}</td><td>{{ formatKes(d.mpesa_minor) }}</td><td>{{ formatKes(d.bank_minor) }}</td>
              <td>{{ formatKes(dayTotal(d)) }}</td>
              <td class="daily-bar"><span :style="{ width: Math.max(0, Math.round((dayTotal(d) / dailyMax) * 100)) + '%' }"></span></td>
            </tr>
            <tr v-if="daily.length">
              <th scope="row">Total</th><th>{{ formatKes(dailySum.cash) }}</th><th>{{ formatKes(dailySum.mpesa) }}</th><th>{{ formatKes(dailySum.bank) }}</th><th>{{ formatKes(dailySum.cash + dailySum.mpesa + dailySum.bank) }}</th><th></th>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
    <div v-if="report && tab === 'hotspot'" class="card card-flush">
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
    <div v-if="vouchers && tab === 'vouchers'" class="card card-flush" data-testid="voucher-report">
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
    <template v-if="mpesa && tab === 'mpesa'">
      <p v-if="mpesa.environment === 'sandbox'" class="notice" role="note">Sandbox receipts are test data. They never move money.</p>
      <div class="card card-flush">
        <div class="card-header"><h2>M-Pesa receipts</h2><p class="description">Money that arrived by paybill or till in this range, by the day it was paid (this ISP's days).</p></div>
        <div class="table-wrap">
          <table>
            <tbody>
              <tr><th scope="row">Received</th><td>{{ mpesa.totals.receipts }} · {{ formatKes(mpesa.totals.amount_minor) }}</td></tr>
              <tr><th scope="row">Matched to customers</th><td>{{ mpesa.totals.matched }} · {{ formatKes(mpesa.totals.matched_amount_minor) }}</td></tr>
              <tr><th scope="row">Verified / waiting / failed</th><td>{{ mpesa.totals.verified }} / {{ mpesa.totals.pending }} / {{ mpesa.totals.failed }}</td></tr>
              <tr><th scope="row">Unmatched / held / dismissed</th><td>{{ mpesa.totals.unmatched }} / {{ mpesa.totals.held }} / {{ mpesa.totals.dismissed }}</td></tr>
              <tr><th scope="row">Waiting for staff (now)</th><td>{{ mpesa.waiting_for_staff.receipts }} · {{ formatKes(mpesa.waiting_for_staff.amount_minor) }} <RouterLink v-if="mpesa.waiting_for_staff.receipts" to="/mpesa">Open receipts</RouterLink></td></tr>
              <tr><th scope="row">Open conflicts (now)</th><td>{{ mpesa.open_conflicts }}</td></tr>
            </tbody>
          </table>
        </div>
      </div>
      <div class="card card-flush">
        <div class="card-header"><h2>By day</h2></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Day</th><th class="num">Receipts</th><th class="num">Received</th><th class="num">Matched</th></tr></thead>
            <tbody>
              <tr v-for="d in mpesa.days" :key="d.day"><td>{{ d.day }}</td><td class="num">{{ d.receipts }}</td><td class="num">{{ formatKes(d.amount_minor) }}</td><td class="num">{{ formatKes(d.matched_amount_minor) }}</td></tr>
            </tbody>
          </table>
          <p v-if="!mpesa.days.length" class="empty">No M-Pesa receipts in this range.</p>
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.bar { display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap; border-bottom: 1px solid var(--border); }
.bar-actions { display: flex; gap: 8px; align-items: center; padding-bottom: 4px; }
.daily-bar { width: 22%; min-width: 80px; }
.daily-bar span { display: block; height: 8px; background: var(--primary, #2563eb); border-radius: 4px; }
</style>
