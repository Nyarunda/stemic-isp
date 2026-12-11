<script setup lang="ts">
import AppDialog from '../components/AppDialog.vue'
import { notify } from '../ui'
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { api, formatTime, type Customer } from '../api'
import { can, session } from '../session'

const rows = ref<Customer[]>([])
const next = ref<string | null>(null)
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const search = ref('')
const status = ref('')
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
  notice.value = ''
  try {
    const details = { name: form.name, phone: form.phone, email: form.email || null, site: form.site, notes: form.notes }
    if (mode.value === 'create') {
      const created = await api<Customer>('POST', '/customers', details)
      notice.value = `Customer added. Account number ${created.account_number}.`
    } else if (selected.value) {
      await api<Customer>('PATCH', '/customers/' + selected.value.id, { revision: selected.value.revision, details })
      notice.value = 'Customer saved.'
    }
    if (session.me?.active_tenant?.id !== tenantId) return
    notify('success','saved')
    clearForm()
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

const actions: Record<string, { path: string; confirm?: string; done: string }> = {
  suspend: { path: 'suspend', done: 'Customer suspended.' },
  reactivate: { path: 'reactivate', done: 'Customer reactivated.' },
  close: {
    path: 'close',
    confirm: 'Close this customer? Closing is final. The account number is kept and never reused.',
    done: 'Customer closed.',
  },
  erase: {
    path: 'erase',
    confirm: 'Erase personal details? Name, phone, email, location and notes are blanked and cannot be recovered. The account number stays.',
    done: 'Personal details erased.',
  },
}

async function act(row: Customer, name: keyof typeof actions) {
  const action = actions[name]!
  if (busy.value || (action.confirm && !window.confirm(action.confirm))) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    await api<Customer>('POST', `/customers/${row.id}/${action.path}`, { revision: row.revision })
    if (session.me?.active_tenant?.id === tenantId) {
      notify('success','updated')
      notice.value = action.done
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
watch(() => session.me?.active_tenant?.id, () => { clearForm(); notice.value = ''; void load() })
onUnmounted(() => { generation++; clearTimeout(timer) })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Customers</h1>
        <p class="description">Customer records for this ISP. The account number is what customers will use when paying by M-Pesa.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" :disabled="busy" @click="openForm('create')">Add customer</button>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="mode" :title="mode === 'create' ? 'Add customer' : 'Edit customer'" :busy="busy" @close="clearForm">
    <form class="card" @submit.prevent="save">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="card-header"><h2>{{ mode === 'create' ? 'Add customer' : 'Edit customer' }}</h2></div>
      <div class="card-content form-grid">
        <div class="field"><label for="c-name">Name</label><input id="c-name" v-model="form.name" class="input" maxlength="120" required /></div>
        <div class="field"><label for="c-phone">Mobile number</label><input id="c-phone" v-model="form.phone" class="input" type="tel" inputmode="tel" placeholder="0712 345 678" required /></div>
        <div class="field"><label for="c-email">Email (optional)</label><input id="c-email" v-model="form.email" class="input" type="email" maxlength="254" /></div>
        <div class="field"><label for="c-site">Location</label><input id="c-site" v-model="form.site" class="input" maxlength="200" /></div>
        <div class="field"><label for="c-notes">Notes (staff only)</label><textarea id="c-notes" v-model="form.notes" class="input" maxlength="1000" rows="3" /></div>
        <div class="actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="clearForm">Cancel</button>
        </div>
      </div>
    </form>
    </AppDialog>

    <div class="card card-flush">
      <div class="card-header">
        <h2>All customers</h2>
        <div class="actions">
          <input v-model="search" class="input" type="search" placeholder="Name, phone or account number" aria-label="Search customers" maxlength="64" />
          <select v-model="status" class="input" aria-label="Filter by status">
            <option value="">All statuses</option>
            <option value="active">Active</option>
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
              <td v-if="canManage || canBilling || can('tickets.read')">
                <div class="actions">
                  <RouterLink v-if="can('tickets.read')" class="btn btn-outline btn-sm" :to="{ path: '/tickets', query: { customer_id: row.id } }">Tickets</RouterLink>
                  <RouterLink v-if="can('tickets.manage') && row.status !== 'closed'" class="btn btn-outline btn-sm" :to="{ path: '/tickets', query: { customer_id: row.id, create: '1' } }">New ticket</RouterLink>
                  <RouterLink v-if="canBilling" class="btn btn-outline btn-sm" :to="`/customers/${row.id}/billing`">Billing</RouterLink>
                  <template v-if="canManage && row.status !== 'closed'">
                    <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="openForm('edit', row)">Edit</button>
                    <button v-if="row.status === 'active'" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="act(row, 'suspend')">Suspend</button>
                    <button v-else class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="act(row, 'reactivate')">Reactivate</button>
                    <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="act(row, 'close')">Close</button>
                  </template>
                  <button v-else-if="canManage && !row.erased_at" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="act(row, 'erase')">Erase details</button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
        <p v-if="!rows.length" class="empty">{{ loading ? 'Loading…' : 'No customers found.' }}</p>
      </div>
      <div v-if="next" class="card-content">
        <button class="btn btn-outline" type="button" :disabled="loading || busy" @click="load(true)">Load more</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 16px; }
</style>
