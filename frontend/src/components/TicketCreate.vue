<script setup lang="ts">
import AppDialog from './AppDialog.vue'
import { onMounted, onUnmounted, ref, watch } from 'vue'
import { api, type Customer, type RouterInventory, type Subscription } from '../api'
import { can, session } from '../session'
import { priorities, type Ticket, type TicketCategory } from '../tickets'
const props = defineProps<{ customerId?: string; categories: TicketCategory[] }>()
const emit = defineEmits<{ cancel: []; created: [ticket: Ticket] }>()
const customer = ref<Customer | null>(null)
const customers = ref<Customer[]>([])
const routers = ref<RouterInventory[]>([])
const subscription = ref<Subscription | null>(null)
const search = ref('')
const subject = ref('')
const category = ref('')
const priority = ref('')
const message = ref('')
const routerId = ref('')
const subscriptionId = ref('')
const orderId = ref('')
const busy = ref(false)
const error = ref('')
const lookupError = ref('')
let generation = 0
let customerGeneration = 0
let timer: ReturnType<typeof setTimeout> | undefined
const tenant = session.me?.active_tenant?.id
function current() { return session.me?.active_tenant?.id === tenant && generation >= 0 }
async function findCustomers() {
  const request = ++customerGeneration
  lookupError.value = ''
  try {
    const rows = await api<Customer[]>('GET', '/customers?' + new URLSearchParams({ search: search.value.trim(), limit: '50' }))
    if (current() && request === customerGeneration) customers.value = rows.filter(row => row.status !== 'closed')
  } catch (e) { if (current() && request === customerGeneration) lookupError.value = String(e instanceof Error ? e.message : e) }
}
async function choose(row: Customer) {
  customer.value = row
  subscription.value = null
  subscriptionId.value = ''
  const id = row.id
  try {
    const sub = await api<Subscription>('GET', '/customers/' + id + '/subscription')
    if (current() && customer.value?.id === id) subscription.value = sub
  } catch { /* Optional link: a subscription may not exist or be readable. */ }
}
watch(search, () => { clearTimeout(timer); timer = setTimeout(() => void findCustomers(), 300) })
onMounted(async () => {
  if (props.customerId) {
    try {
      const row = await api<Customer>('GET', '/customers/' + encodeURIComponent(props.customerId))
      if (current() && row.status !== 'closed') await choose(row)
    } catch (e) { if (current()) lookupError.value = e instanceof Error ? e.message : String(e) }
  } else if (can('customers.read')) void findCustomers()
  if (can('routers.read')) {
    try { const rows = await api<RouterInventory[]>('GET', '/routers'); if (current()) routers.value = rows.filter(row => !row.retired_at) } catch { /* Optional link. */ }
  }
})
onUnmounted(() => { generation = -1; clearTimeout(timer) })
async function save() {
  if (busy.value || !customer.value || !category.value || !can('tickets.manage') || !current()) return
  busy.value = true; error.value = ''
  try {
    const ticket = await api<Ticket>('POST', '/tickets', {
      customer_id: customer.value.id, subject: subject.value.trim(), category_id: category.value,
      priority: priority.value || null, message: message.value.trim(), router_id: routerId.value || null,
      subscription_id: subscriptionId.value || null, order_id: orderId.value.trim() || null,
    })
    if (current()) emit('created', ticket)
  } catch (e) { if (current()) error.value = e instanceof Error ? e.message : String(e) }
  finally { busy.value = false }
}
</script>
<template>
  <AppDialog title="New support ticket" :busy="busy" @close="emit('cancel')">
  <form class="card" aria-label="Create support ticket" @submit.prevent="save">
    <div class="card-header"><h2>New support ticket</h2></div>
    <div class="card-content stack">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p v-if="lookupError" class="error-text" role="alert">{{ lookupError }}</p>
      <div v-if="customer" class="actions">
        <strong>{{ customer.name }} · {{ customer.account_number }}</strong>
        <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="customer = null; subscription = null; subscriptionId = ''; findCustomers()">Change customer</button>
      </div>
      <div v-else class="stack">
        <label for="ticket-customer-search">Find customer</label>
        <input id="ticket-customer-search" v-model="search" class="input" type="search" maxlength="64" placeholder="Name or account number" />
        <div class="customer-options">
          <button v-for="row in customers" :key="row.id" type="button" class="btn btn-outline" @click="choose(row)">{{ row.name }} · {{ row.account_number }}</button>
        </div>
        <p v-if="!customers.length" class="muted">No matching active customers.</p>
      </div>
      <div class="field"><label for="ticket-subject">Subject</label><input id="ticket-subject" v-model="subject" class="input" required maxlength="160" /></div>
      <div class="form-grid">
        <div class="field"><label for="ticket-category">Category</label><select id="ticket-category" v-model="category" class="input" required><option value="" disabled>Choose category</option><option v-for="item in categories.filter(c => c.active)" :key="item.id" :value="item.id">{{ item.name }}</option></select></div>
        <div class="field"><label for="ticket-priority">Priority</label><select id="ticket-priority" v-model="priority" class="input"><option value="">Category default</option><option v-for="item in priorities" :key="item">{{ item }}</option></select></div>
        <div v-if="subscription" class="field"><label for="ticket-subscription">Subscription (optional)</label><select id="ticket-subscription" v-model="subscriptionId" class="input"><option value="">None</option><option :value="subscription.id">{{ subscription.status }} subscription</option></select></div>
        <div class="field"><label for="ticket-router">Router (optional)</label><select id="ticket-router" v-model="routerId" class="input"><option value="">None</option><option v-for="row in routers" :key="row.id" :value="row.id">{{ row.name }}</option></select></div>
        <div class="field"><label for="ticket-order">Hotspot order ID (optional)</label><input id="ticket-order" v-model="orderId" class="input" maxlength="36" /></div>
      </div>
      <div class="field"><label for="ticket-message">Initial message</label><textarea id="ticket-message" v-model="message" class="input text-area" rows="5" maxlength="4000" required /></div>
      <div class="actions"><button class="btn" :disabled="busy || !customer || !category || !subject.trim() || !message.trim()" type="submit">{{ busy ? 'Creating…' : 'Create ticket' }}</button><button class="btn btn-outline" type="button" :disabled="busy" @click="emit('cancel')">Cancel</button></div>
    </div>
  </form>
  </AppDialog>
</template>
<style scoped>
.stack { display:grid; gap:12px; }
.actions,.customer-options { display:flex; flex-wrap:wrap; gap:8px; align-items:center; }
.customer-options { max-height:220px; overflow:auto; }
.text-area { height:auto; min-height:100px; padding:10px; resize:vertical; }
</style>
