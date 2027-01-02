<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import RowActions, { type Action } from '../components/RowActions.vue'
import CustomerTicketsDialog from '../components/CustomerTicketsDialog.vue'
import CustomerBillingDialog from '../components/CustomerBillingDialog.vue'
import CustomersImportDialog from '../components/CustomersImportDialog.vue'
import { notify } from '../ui'
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, formatTime, type Customer } from '../api'
import { can, session } from '../session'

const rows = ref<Customer[]>([])
const next = ref<string | null>(null)
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const added = ref<Customer | null>(null)
// A network login shown once after staff issue it.
const login = ref<{ name: string; username: string; password: string } | null>(null)
const loginAsk = ref<Customer | null>(null)
const pending = ref<{ row: Customer; name: keyof typeof actions } | null>(null)
const importing = ref(false)
const search = ref('')
// The dashboard and sidebar open this page with ?status=no_pass.
const route = useRoute()
const router = useRouter()
const statusFromAddress = () => (['active', 'suspended', 'closed', 'no_pass'].includes(String(route.query.status)) ? String(route.query.status) : '')
const status = ref(statusFromAddress())
// The sidebar link changes only the address while this page is open.
watch(() => route.query.status, () => { status.value = statusFromAddress() })
// "+ New > Customer" in the header lands here.
onMounted(() => { if (route.query.create === '1' && canManage.value) { openForm('create'); void router.replace({ query: { ...route.query, create: undefined } }) } })
const mode = ref<'create' | 'edit' | null>(null)
const selected = ref<Customer | null>(null)
const form = reactive({ name: '', phone: '', email: '', site: '', notes: '' })
const canManage = computed(() => can('customers.manage'))
const canBilling = computed(() => can('billing.read'))
let generation = 0
let timer: ReturnType<typeof setTimeout> | undefined

function clearForm() {
  mode.value = null
  selected.value = null
  Object.assign(form, { name: '', phone: '', email: '', site: '', notes: '' })
}

async function load(append = false) {
  const current = ++generation
  loading.value = true
  error.value = ''
  if (!append) {
    rows.value = []
    next.value = null
  }
  try {
    const params = new URLSearchParams({ limit: '50' })
    if (search.value.trim()) params.set('search', search.value.trim())
    if (status.value) params.set('status', status.value)
    if (append && next.value) params.set('after', next.value)
    const result = await api<Customer[]>('GET', '/customers?' + params.toString())
    if (generation !== current) return
    rows.value = append ? [...rows.value, ...result] : result
    next.value = result.length === 50 ? result[result.length - 1]!.id : null
  } catch (e) {
    if (generation === current) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    if (generation === current) loading.value = false
  }
}

function reloadSoon() {
  clearTimeout(timer)
  timer = setTimeout(() => void load(), 300)
}

function openForm(action: 'create' | 'edit', row?: Customer) {
  clearForm()
  mode.value = action
  selected.value = row ?? null
  if (row) {
    Object.assign(form, { name: row.name, phone: row.phone ?? '', email: row.email ?? '', site: row.site, notes: row.notes })
  }
}

async function save() {
  if (!mode.value || busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    const details = { name: form.name, phone: form.phone, email: form.email || null, site: form.site, notes: form.notes }
    if (mode.value === 'create') {
      added.value = await api<Customer>('POST', '/customers', details)
    } else if (selected.value) {
      await api<Customer>('PATCH', '/customers/' + selected.value.id, { revision: selected.value.revision, details })
    }
    if (session.me?.active_tenant?.id !== tenantId) return
    notify('success', mode.value === 'create' ? 'created' : 'saved')
    clearForm()
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

const actions: Record<string, { path: string; title: string; confirm: string; button: string; destructive?: boolean }> = {
  suspend: { path: 'suspend', title: 'Suspend customer', confirm: 'Service is paused until you reactivate this customer.', button: 'Suspend' },
  reactivate: { path: 'reactivate', title: 'Reactivate customer', confirm: 'This customer returns to active.', button: 'Reactivate' },
  close: { path: 'close', title: 'Close customer', confirm: 'Closing is final. The account number is kept and never reused.', button: 'Close customer', destructive: true },
  erase: { path: 'erase', title: 'Erase personal details', confirm: 'Name, phone, email, location and notes are blanked and cannot be recovered. The account number stays.', button: 'Erase details', destructive: true },
}

function rowActions(row: Customer): Action[] {
  const list: Action[] = []
  if (can('tickets.read')) list.push({ key: 'tickets', label: 'Tickets', icon: 'ticket', short: 'Tickets' })
  if (can('tickets.manage') && row.status !== 'closed') list.push({ key: 'new-ticket', label: 'New ticket', icon: 'plus', short: 'Ticket' })
  if (canBilling.value) list.push({ key: 'billing', label: 'Billing', icon: 'receipt', short: 'Billing' })
  if (canManage.value && row.status !== 'closed') {
    list.push({ key: 'edit', label: 'Edit', icon: 'edit', short: 'Edit' })
    list.push({ key: 'network-login', label: 'Network login', icon: 'lock', short: 'Login' })
    list.push(row.status === 'active' ? { key: 'suspend', label: 'Suspend', icon: 'pause', short: 'Suspend' } : { key: 'reactivate', label: 'Reactivate', icon: 'play', short: 'Resume' })
    list.push({ key: 'close', label: 'Close', destructive: true, icon: 'ban', short: 'Close' })
  } else if (canManage.value && !row.erased_at) list.push({ key: 'erase', label: 'Erase details', destructive: true, icon: 'trash', short: 'Erase' })
  return list
}

// Tickets, new ticket and billing open in windows over this list.
const windowFor = ref<{ kind: 'tickets' | 'new-ticket' | 'billing'; row: Customer } | null>(null)
function rowAction(row: Customer, key: string) {
  if (busy.value) return
  if (key === 'tickets') windowFor.value = { kind: 'tickets', row }
  else if (key === 'new-ticket') windowFor.value = { kind: 'new-ticket', row }
  else if (key === 'billing') windowFor.value = { kind: 'billing', row }
  else if (key === 'edit') openForm('edit', row)
  else if (key === 'network-login') { error.value = ''; loginAsk.value = row }
  else if (key in actions) { error.value = ''; pending.value = { row, name: key } }
}

async function issueLogin() {
  const row = loginAsk.value
  if (!row || busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    const r = await api<{ username: string; password: string }>('POST', `/customers/${row.id}/access-secret`, {})
    if (session.me?.active_tenant?.id === tenantId) {
      login.value = { name: row.name, username: r.username, password: r.password }
      loginAsk.value = null
    }
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function confirmAction() {
  const item = pending.value
  if (!item || busy.value) return
  const action = actions[item.name]!
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    await api<Customer>('POST', `/customers/${item.row.id}/${action.path}`, { revision: item.row.revision })
    if (session.me?.active_tenant?.id === tenantId) {
      notify('success', 'updated')
      pending.value = null
      await load()
    }
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

onMounted(() => load())
watch([search, status], reloadSoon)
watch(() => session.me?.active_tenant?.id, () => { clearForm(); pending.value = null; added.value = null; void load() })
onUnmounted(() => { generation++; clearTimeout(timer) })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Customers</h1>
        <p class="description">Customer records for this ISP. The account number is what customers will use when paying by M-Pesa.</p>
      </div>
      <div v-if="canManage" class="dialog-actions">
        <button class="btn btn-outline" type="button" :disabled="busy" @click="importing = true">Import from CSV</button>
        <button class="btn" type="button" :disabled="busy" @click="openForm('create')">Add customer</button>
      </div>
    </div>
    <p v-if="error && !mode && !pending" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="mode" :title="mode === 'create' ? 'Add customer' : 'Edit customer'" :busy="busy" @close="clearForm">
      <form class="dialog-form" :aria-label="mode === 'create' ? 'Add customer' : 'Edit customer'" @submit.prevent="save">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="c-name">Name</label><input id="c-name" v-model="form.name" class="input" maxlength="120" required /></div>
        <div class="field"><label for="c-phone">Mobile number</label><input id="c-phone" v-model="form.phone" class="input" type="tel" inputmode="tel" placeholder="0712 345 678" required /></div>
        <div class="field"><label for="c-email">Email (optional)</label><input id="c-email" v-model="form.email" class="input" type="email" maxlength="254" /></div>
        <div class="field"><label for="c-site">Location</label><input id="c-site" v-model="form.site" class="input" maxlength="200" /></div>
        <div class="field span-2"><label for="c-notes">Notes (staff only)</label><textarea id="c-notes" v-model="form.notes" class="input" maxlength="1000" rows="3" /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="clearForm">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="pending" :title="actions[pending.name]!.title" :busy="busy" @close="pending = null">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p><strong>{{ pending.row.name }}</strong> · <span class="mono">{{ pending.row.account_number }}</span></p>
      <p>{{ actions[pending.name]!.confirm }}</p>
      <div class="dialog-actions">
        <button class="btn" :class="{ 'btn-destructive': actions[pending.name]!.destructive }" type="button" :disabled="busy" @click="confirmAction">{{ busy ? 'Working…' : actions[pending.name]!.button }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="pending = null">Cancel</button>
      </div>
    </AppDialog>

    <AppDialog v-if="loginAsk" title="Network login" :busy="busy" @close="loginAsk = null">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p>Make a new network password for <strong>{{ loginAsk.name }}</strong>? Any earlier password stops working. It is shown once.</p>
      <div class="dialog-actions">
        <button class="btn" type="button" :disabled="busy" @click="issueLogin">{{ busy ? 'Working…' : 'Make password' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="loginAsk = null">Cancel</button>
      </div>
    </AppDialog>

    <AppDialog v-if="login" title="Network login" @close="login = null">
      <p>For <strong>{{ login.name }}</strong>. Write it down now; it is not shown again.</p>
      <p>User name: <strong class="mono">{{ login.username }}</strong></p>
      <p>Password: <strong class="mono">{{ login.password }}</strong></p>
      <div class="dialog-actions"><button class="btn" type="button" @click="login = null">Done</button></div>
    </AppDialog>

    <AppDialog v-if="added" title="Customer added" @close="added = null">
      <p>Account number for <strong>{{ added.name }}</strong>:</p>
      <p class="account mono">{{ added.account_number }}</p>
      <p class="muted">Customers use this number when paying by M-Pesa.</p>
      <div class="dialog-actions"><button class="btn" type="button" @click="added = null">Done</button></div>
    </AppDialog>

    <div class="card card-flush">
      <div class="card-header">
        <h2>All customers</h2>
        <div class="actions">
          <input v-model="search" class="input" type="search" placeholder="Name, phone or account number" aria-label="Search customers" maxlength="64" />
          <select v-model="status" class="input" aria-label="Filter by status">
            <option value="">All statuses</option>
            <option value="active">Active</option>
            <option value="no_pass">No active pass</option>
            <option value="suspended">Suspended</option>
            <option value="closed">Closed</option>
          </select>
        </div>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Customer</th><th>Account</th><th>Mobile</th><th>Status</th><th>Updated</th><th v-if="canManage || canBilling || can('tickets.read')">Actions</th></tr></thead>
          <tbody>
            <tr v-for="row in rows" :key="row.id">
              <td><div class="cell-primary">{{ row.name }}</div><div class="cell-secondary">{{ row.site || 'No location' }}</div></td>
              <td class="mono">{{ row.account_number }}</td>
              <td class="mono">{{ row.phone ?? '—' }}</td>
              <td><span class="badge badge-outline">{{ row.erased_at ? 'Erased' : row.status }}</span></td>
              <td>{{ formatTime(row.updated_at) }}</td>
              <td v-if="canManage || canBilling || can('tickets.read')"><RowActions :actions="rowActions(row)" :label="'Actions for ' + row.name" :disabled="busy" @select="rowAction(row, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="!rows.length" :loading="loading" text="No customers found." />
      </div>
      <div v-if="next" class="card-content">
        <button class="btn btn-outline" type="button" :disabled="loading || busy" @click="load(true)">Load more</button>
      </div>
    </div>
    <CustomerTicketsDialog v-if="windowFor && windowFor.kind !== 'billing'" :customer-id="windowFor.row.id" :name="windowFor.row.name" :create="windowFor.kind === 'new-ticket'" @close="windowFor = null" />
  <CustomersImportDialog v-if="importing" @close="importing = false" @imported="load()" />
  <CustomerBillingDialog v-if="windowFor && windowFor.kind === 'billing'" :customer-id="windowFor.row.id" :name="windowFor.row.name" @close="windowFor = null" />
</div>
</template>

<style scoped>
.account { font-size: 22px; line-height: 30px; margin: 0; }
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 10px; }
</style>
