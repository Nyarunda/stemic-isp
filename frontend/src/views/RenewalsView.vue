<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import { api, formatTime } from '../api'
import Empty from '../components/Empty.vue'
import CustomerBillingDialog from '../components/CustomerBillingDialog.vue'

// Customers who need to renew: paid period ending soon, or already ended. Read-only.
type Row = { customer_id: string; account_number: string; name: string; plan_name: string; price_minor: number; ends_at: string }
const view = ref<'due' | 'expired'>('due')
const days = ref(5)
const rows = ref<Row[]>([])
const loading = ref(true)
const error = ref('')
const open = ref<{ id: string; name: string } | null>(null)

async function load() {
  loading.value = true; error.value = ''
  try {
    rows.value = await api<Row[]>('GET', '/reports/renewals?view=' + view.value + '&days=' + days.value)
  } catch (e) {
    rows.value = []; error.value = e instanceof Error ? e.message : String(e)
  } finally { loading.value = false }
}
// New and lapsed customers per month (counts only).
type Month = { month: string; new_customers: number; lapsed: number }
const months = ref<Month[]>([])
async function loadMonths() {
  try { months.value = await api<Month[]>('GET', '/reports/churn') } catch { months.value = [] }
}
const money = (m: number) => 'KES ' + (m / 100).toLocaleString('en-KE', { minimumFractionDigits: 2 })
onMounted(() => { void load(); void loadMonths() })
watch([view, days], load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Renewals</h1>
        <p class="muted">Customers whose paid period ends soon, or has already ended. Open a customer to record a payment or a promise to pay.</p>
      </div>
    </div>
    <div class="filters">
      <select v-model="view" class="input" aria-label="Which customers">
        <option value="due">Ending soon</option>
        <option value="expired">Already ended</option>
      </select>
      <select v-model.number="days" class="input" aria-label="Days ahead" :disabled="view === 'expired'">
        <option :value="2">Next 2 days</option>
        <option :value="5">Next 5 days</option>
        <option :value="14">Next 14 days</option>
        <option :value="45">Next 45 days</option>
      </select>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="rows.length">
          <thead><tr><th>Customer</th><th>Account</th><th>Plan</th><th>Price</th><th>{{ view === 'due' ? 'Ends' : 'Ended' }}</th></tr></thead>
          <tbody>
            <tr v-for="r in rows" :key="r.customer_id">
              <td><a href="#" @click.prevent="open = { id: r.customer_id, name: r.name }">{{ r.name }}</a></td>
              <td class="mono">{{ r.account_number }}</td>
              <td>{{ r.plan_name }}</td>
              <td>{{ money(r.price_minor) }}</td>
              <td>{{ formatTime(r.ends_at) }}</td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" :text="view === 'due' ? 'No one is due to renew in this window.' : 'No one has an ended period.'" />
      </div>
    </div>
    <div v-if="months.length" class="card card-flush">
      <div class="card-header"><h2>Customer movement</h2><span class="description">New customers started paying; lapsed customers' last paid period ended and they have not paid since.</span></div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Month</th><th>New</th><th>Lapsed</th><th>Net</th></tr></thead>
          <tbody>
            <tr v-for="m in months" :key="m.month">
              <td class="mono">{{ m.month }}</td><td>{{ m.new_customers }}</td><td>{{ m.lapsed }}</td>
              <td>{{ m.new_customers - m.lapsed > 0 ? '+' : '' }}{{ m.new_customers - m.lapsed }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
    <CustomerBillingDialog v-if="open" :customer-id="open.id" :name="open.name" @close="open = null; load()" />
  </div>
</template>
