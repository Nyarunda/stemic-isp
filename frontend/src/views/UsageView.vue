<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, formatTime } from '../api'
import Empty from '../components/Empty.vue'
import CustomerBillingDialog from '../components/CustomerBillingDialog.vue'

// Customers on a capped plan and how much of the cap this paid period has used. Read-only.
type Row = {
  customer_id: string; account_number: string; name: string; plan_name: string
  data_cap_mb: number; used_mb: number; fup_down_kbps: number | null; fup_up_kbps: number | null; ends_at: string
}
const rows = ref<Row[]>([])
const loading = ref(true)
const error = ref('')
const show = ref<'all' | 'near' | 'over'>('all')
const open = ref<{ id: string; name: string } | null>(null)

const pct = (r: Row) => Math.round((r.used_mb / r.data_cap_mb) * 100)
const shown = computed(() => rows.value.filter((r) => show.value === 'all' || (show.value === 'over' ? pct(r) >= 100 : pct(r) >= 80)))
const gb = (mb: number) => (mb / 1024).toLocaleString('en-KE', { maximumFractionDigits: 1 }) + ' GB'
const mbps = (k: number | null) => (k ? (k / 1000).toLocaleString('en-KE', { maximumFractionDigits: 2 }) + ' Mbps' : '-')

async function load() {
  loading.value = true; error.value = ''
  try {
    rows.value = await api<Row[]>('GET', '/reports/usage')
  } catch (e) {
    rows.value = []; error.value = e instanceof Error ? e.message : String(e)
  } finally { loading.value = false }
}
onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Data usage</h1>
        <p class="muted">Customers on a plan with a data cap, and how much of it this paid period has used. Figures come from the router's own counters and are approximate. Nothing here changes a customer's speed.</p>
      </div>
    </div>
    <div class="filters">
      <select v-model="show" class="input" aria-label="Which customers">
        <option value="all">All capped customers</option>
        <option value="near">80% or more used</option>
        <option value="over">Cap reached</option>
      </select>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="shown.length">
          <thead><tr><th>Customer</th><th>Account</th><th>Plan</th><th>Used</th><th>Cap</th><th>%</th><th>Speed after cap</th><th>Period ends</th></tr></thead>
          <tbody>
            <tr v-for="r in shown" :key="r.customer_id">
              <td><a href="#" @click.prevent="open = { id: r.customer_id, name: r.name }">{{ r.name }}</a></td>
              <td class="mono">{{ r.account_number }}</td>
              <td>{{ r.plan_name }}</td>
              <td>{{ gb(r.used_mb) }}</td>
              <td>{{ gb(r.data_cap_mb) }}</td>
              <td><span class="badge" :class="pct(r) >= 100 ? 'badge-destructive' : pct(r) >= 80 ? 'badge-warning' : 'badge-outline'">{{ pct(r) }}%</span></td>
              <td>{{ mbps(r.fup_down_kbps) }} / {{ mbps(r.fup_up_kbps) }}</td>
              <td>{{ formatTime(r.ends_at) }}</td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" text="No capped customers match." />
      </div>
    </div>
    <CustomerBillingDialog v-if="open" :customer-id="open.id" :name="open.name" @close="open = null; load()" />
  </div>
</template>
