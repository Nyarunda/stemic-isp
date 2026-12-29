<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { api } from '../api'
import Empty from '../components/Empty.vue'
import CustomerBillingDialog from '../components/CustomerBillingDialog.vue'

// Customers who have promised to pay by a date. Recording and cancelling happen on the customer's billing window.
type Row = {
  id: string; customer_id: string; customer_name: string; account_number: string
  promised_on: string; note: string; state: 'standing' | 'lapsed' | 'cancelled'
}
const rows = ref<Row[]>([])
const loading = ref(true)
const error = ref('')
const open = ref<{ id: string; name: string } | null>(null)
const label: Record<string, string> = { standing: 'Standing', lapsed: 'Date passed', cancelled: 'Cancelled' }

async function load() {
  loading.value = true
  error.value = ''
  try {
    rows.value = await api<Row[]>('GET', '/promises')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}
onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Pay later</h1>
        <p class="muted">Customers who promised to pay by a date. They are not suspended for non-payment until then. Promises whose date passed in the last 30 days stay listed so you can follow up.</p>
      </div>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="rows.length">
          <thead><tr><th>Customer</th><th>Account</th><th>Pays by</th><th>Note</th><th>Status</th></tr></thead>
          <tbody>
            <tr v-for="r in rows" :key="r.id">
              <td><a href="#" @click.prevent="open = { id: r.customer_id, name: r.customer_name }">{{ r.customer_name }}</a></td>
              <td class="mono">{{ r.account_number }}</td>
              <td>{{ r.promised_on }}</td>
              <td>{{ r.note || '—' }}</td>
              <td><span class="badge" :class="r.state === 'standing' ? 'badge-success' : 'badge-warning'">{{ label[r.state] }}</span></td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" text="No promises to pay. Record one from a customer's billing window." />
      </div>
    </div>
    <CustomerBillingDialog v-if="open" :customer-id="open.id" :name="open.name" @close="open = null; load()" />
  </div>
</template>
