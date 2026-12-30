<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { api, formatKes, formatTime, parseKes, type Plan, type PlanCustomers, type PlanRouter, type PlanSales, type RouterInventory, type Services } from '../api'
import { can, session } from '../session'
import TabBar from '../components/TabBar.vue'
import { useTab } from '../tabs'

const services = ref<Services>({ pppoe_enabled: false, hotspot_enabled: false })
const plans = ref<Plan[]>([])
const sales = ref<Record<string, PlanSales>>({})
const customers = ref<Record<string, number>>({})
const picked = ref<string[]>([])
const batch = reactive({ down_mbps: '', up_mbps: '' })
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const mode = ref<'create' | 'edit' | null>(null)
const selected = ref<Plan | null>(null)
const showRetired = ref(false)
const form = reactive({
  kind: 'pppoe' as 'pppoe' | 'hotspot',
  name: '', price: '', period_months: 1, duration_minutes: 60,
  down_mbps: '5', up_mbps: '2',
  capped: false, data_cap_mb: 100000, fup_down_mbps: '1', fup_up_mbps: '0.5',
  grace_days: 3, grace_reduced: false, grace_down_mbps: '1', grace_up_mbps: '0.5',
})
const canManage = computed(() => can('plans.manage'))
const canAssign = computed(() => can('plans.manage') && can('routers.read'))
const assigning = ref<Plan | null>(null)
const liveRouters = ref<RouterInventory[]>([])
const chosen = ref<string[]>([])
const retiredLinks = ref<PlanRouter[]>([])
const canSetup = computed(() => can('tenant.manage'))
const find = ref('')
const kindFilter = ref('')
const visible = computed(() => {
  const q = find.value.trim().toLowerCase()
  return plans.value.filter((p) => (showRetired.value || !p.retired_at)
    && (!kindFilter.value || p.kind === kindFilter.value)
    && (!q || p.name.toLowerCase().includes(q)))
})
const anyService = computed(() => services.value.pppoe_enabled || services.value.hotspot_enabled)
let generation = 0

// One-click starting points for a hotspot pass; the price is still entered by hand.
const passTemplates = [
  { label: '30 minutes', minutes: 30 },
  { label: '1 hour', minutes: 60 },
  { label: '2 hours', minutes: 120 },
  { label: '6 hours', minutes: 360 },
  { label: '12 hours', minutes: 720 },
  { label: '24 hours', minutes: 1440 },
  { label: '7 days', minutes: 10080 },
]

function applyTemplate(template: { label: string; minutes: number }) {
  form.duration_minutes = template.minutes
  if (!form.name.trim()) form.name = template.label
}

const kbps = (mbps: string) => Math.round(Number(mbps) * 1000)
const mbps = (value: number) => String(value / 1000)
const speed = (down: number, up: number) => `${mbps(down)} / ${mbps(up)} Mbps`

function describe(plan: Plan): string {
  if (plan.kind === 'hotspot') {
    const m = plan.duration_minutes ?? 0
    return m % 1440 === 0 ? `${m / 1440} day(s)` : m % 60 === 0 ? `${m / 60} hour(s)` : `${m} min`
  }
  return plan.period_months === 1 ? 'Monthly' : `Every ${plan.period_months} months`
}

function clearForm() {
  mode.value = null
  selected.value = null
  assigning.value = null
}

// Administrative record only: nothing here contacts or changes a router.
async function openAssign(plan: Plan) {
  if (busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    const [routers, linked] = await Promise.all([
      api<RouterInventory[]>('GET', '/routers?limit=50'),
      api<PlanRouter[]>('GET', '/plans/' + plan.id + '/routers'),
    ])
    if (session.me?.active_tenant?.id !== tenantId) return
    liveRouters.value = routers.filter((r) => !r.retired_at)
    chosen.value = linked.filter((r) => !r.retired_at).map((r) => r.id)
    retiredLinks.value = linked.filter((r) => r.retired_at)
    mode.value = null
    assigning.value = plan
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
async function saveAssign() {
  const plan = assigning.value
  if (!plan || busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    await api<PlanRouter[]>('PUT', '/plans/' + plan.id + '/routers', { router_ids: [...chosen.value] })
    if (session.me?.active_tenant?.id !== tenantId) return
    assigning.value = null
    notice.value = 'Routers saved for ' + plan.name + '. This is a record only; no router was changed.'
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function applyBatch() {
  if (busy.value || !picked.value.length) return
  const down = kbps(batch.down_mbps)
  const up = kbps(batch.up_mbps)
  if (!Number.isFinite(down) || !Number.isFinite(up) || down <= 0 || up <= 0) {
    error.value = 'Enter both speeds in Mbps, for example 5 and 2.'
    return
  }
  if (!window.confirm(`Set ${picked.value.length} plan(s) to ${batch.down_mbps} / ${batch.up_mbps} Mbps? Changes apply to future use only.`)) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    const items = picked.value.flatMap((id) => {
      const plan = plans.value.find((candidate) => candidate.id === id)
      return plan ? [{ id, revision: plan.revision }] : []
    })
    await api<Plan[]>('POST', '/plans/batch-speed', { items, down_kbps: down, up_kbps: up })
    if (session.me?.active_tenant?.id !== tenantId) return
    notice.value = `Speeds updated on ${items.length} plan(s).`
    picked.value = []
    batch.down_mbps = ''
    batch.up_mbps = ''
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function load() {
  const current = ++generation
  loading.value = true
  error.value = ''
  try {
    const [s, p, sold, subscribed] = await Promise.all([
      api<Services>('GET', '/services'),
      api<Plan[]>('GET', '/plans'),
      api<PlanSales[]>('GET', '/plans/hotspot-sales?days=30'),
      api<PlanCustomers[]>('GET', '/plans/customer-counts'),
    ])
    if (generation !== current) return
    services.value = s
    plans.value = p
    sales.value = Object.fromEntries(sold.map((row) => [row.plan_id, row]))
    customers.value = Object.fromEntries(subscribed.map((row) => [row.plan_id, row.customers]))
    picked.value = picked.value.filter((id) => p.some((plan) => plan.id === id && !plan.retired_at))
  } catch (e) {
    if (generation === current) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    if (generation === current) loading.value = false
  }
}

async function saveServices() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    services.value = await api<Services>('PUT', '/services', { ...services.value })
    notice.value = 'Service setup saved.'
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

function openCreate(kind: 'pppoe' | 'hotspot') {
  clearForm()
  Object.assign(form, {
    kind, name: '', price: '', period_months: 1, duration_minutes: 60,
    down_mbps: '5', up_mbps: '2', capped: false, data_cap_mb: 100000,
    fup_down_mbps: '1', fup_up_mbps: '0.5', grace_days: kind === 'pppoe' ? 3 : 0,
    grace_reduced: false, grace_down_mbps: '1', grace_up_mbps: '0.5',
  })
  mode.value = 'create'
}

function openEdit(plan: Plan) {
  clearForm()
  Object.assign(form, {
    kind: plan.kind, name: plan.name, price: (plan.price_minor / 100).toFixed(2),
    period_months: plan.period_months ?? 1, duration_minutes: plan.duration_minutes ?? 60,
    down_mbps: mbps(plan.down_kbps), up_mbps: mbps(plan.up_kbps),
    capped: plan.data_cap_mb !== null, data_cap_mb: plan.data_cap_mb ?? 100000,
    fup_down_mbps: plan.fup_down_kbps ? mbps(plan.fup_down_kbps) : '1',
    fup_up_mbps: plan.fup_up_kbps ? mbps(plan.fup_up_kbps) : '0.5',
    grace_days: plan.grace_days, grace_reduced: plan.grace_down_kbps !== null,
    grace_down_mbps: plan.grace_down_kbps ? mbps(plan.grace_down_kbps) : '1',
    grace_up_mbps: plan.grace_up_kbps ? mbps(plan.grace_up_kbps) : '0.5',
  })
  selected.value = plan
  mode.value = 'edit'
}

function terms() {
  const price = parseKes(form.price)
  if (price === null) throw new Error('Enter the price in KES, for example 1500 or 1500.50.')
  const pppoe = form.kind === 'pppoe'
  return {
    name: form.name,
    price_minor: price,
    period_months: pppoe ? form.period_months : null,
    duration_minutes: pppoe ? null : form.duration_minutes,
    down_kbps: kbps(form.down_mbps),
    up_kbps: kbps(form.up_mbps),
    data_cap_mb: form.capped ? form.data_cap_mb : null,
    fup_down_kbps: form.capped ? kbps(form.fup_down_mbps) : null,
    fup_up_kbps: form.capped ? kbps(form.fup_up_mbps) : null,
    grace_days: pppoe ? form.grace_days : 0,
    grace_down_kbps: pppoe && form.grace_reduced ? kbps(form.grace_down_mbps) : null,
    grace_up_kbps: pppoe && form.grace_reduced ? kbps(form.grace_up_mbps) : null,
  }
}

async function save() {
  if (!mode.value || busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    if (mode.value === 'create') {
      await api<Plan>('POST', '/plans', { kind: form.kind, terms: terms() })
    } else if (selected.value) {
      await api<Plan>('PATCH', '/plans/' + selected.value.id, { revision: selected.value.revision, terms: terms() })
    }
    if (session.me?.active_tenant?.id !== tenantId) return
    clearForm()
    notice.value = 'Plan saved. Changes apply to future invoices only.'
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function retire(plan: Plan) {
  if (busy.value || !window.confirm('Retire ' + plan.name + '? It can no longer be sold. Existing records keep their terms.')) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  try {
    await api<Plan>('POST', '/plans/' + plan.id + '/retire', { revision: plan.revision })
    if (session.me?.active_tenant?.id === tenantId) {
      notice.value = 'Plan retired.'
      await load()
    }
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

onMounted(() => load())
watch(() => session.me?.active_tenant?.id, () => { clearForm(); notice.value = ''; void load() })
onUnmounted(() => { generation++ })
const tabList = [{ key: 'plans', label: 'Plans' }, { key: 'setup', label: 'Service setup' }]
const { tab, setTab } = useTab(() => tabList.map((t) => t.key))
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Plans and services</h1>
        <p class="description">What this ISP sells. Plans are definitions only: nothing here charges a customer or changes a router.</p>
      </div>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error && !mode && !assigning" class="error-text" role="alert">{{ error }}</p>

    <TabBar :tabs="tabList" :model-value="tab" label="Plan sections" @update:model-value="setTab" />

    <form v-if="tab === 'setup'" class="card" @submit.prevent="saveServices">
      <div class="card-header">
        <h2>Service setup</h2>
        <p class="description">Turn on the services you sell. Turning one off hides its plans from sale and deletes nothing.</p>
      </div>
      <div class="card-content form-grid">
        <label class="check"><input v-model="services.pppoe_enabled" type="checkbox" :disabled="!canSetup || busy" /> Monthly home and business internet (PPPoE)</label>
        <label class="check"><input v-model="services.hotspot_enabled" type="checkbox" :disabled="!canSetup || busy" /> Pay-as-you-go hotspot</label>
        <div v-if="canSetup" class="actions"><button class="btn" type="submit" :disabled="busy">Save setup</button></div>
      </div>
    </form>

    <AppDialog v-if="assigning" :title="'Routers for ' + assigning.name" :busy="busy" @close="clearForm">
    <form class="dialog-form" aria-label="Routers for this plan" @submit.prevent="saveAssign">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="hint">Choose where this plan is offered. This is a record only: nothing is sent to a router and no router is changed. A plan with none chosen shows "Not assigned".</p>
      <div class="span-2 stack">
        <p v-if="!liveRouters.length" class="description">No routers are registered yet.</p>
        <label v-for="router in liveRouters" :key="router.id" class="check">
          <input v-model="chosen" type="checkbox" :value="router.id" :disabled="busy" />
          {{ router.name }}<span class="cell-secondary"> {{ router.site || 'No site' }}</span>
        </label>
        <p v-if="retiredLinks.length" class="description">Kept as history (retired): {{ retiredLinks.map((r) => r.name).join(', ') }}.</p>
      </div>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="clearForm">Cancel</button>
      </div>
    </form>
    </AppDialog>

    <AppDialog v-if="mode" wide :title="(mode === 'create' ? 'New ' : 'Edit ') + (form.kind === 'pppoe' ? 'monthly plan' : 'hotspot plan')" :busy="busy" @close="clearForm">
    <form class="dialog-form" aria-label="Plan" @submit.prevent="save">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="hint">Price changes affect future invoices only.</p>
        <div v-if="form.kind === 'hotspot' && mode === 'create'" class="field span-2">
          <label>Quick pass length</label>
          <div class="actions">
            <button v-for="template in passTemplates" :key="template.minutes" class="btn btn-outline btn-sm" type="button" @click="applyTemplate(template)">{{ template.label }}</button>
          </div>
        </div>
        <div class="field"><label for="plan-name">Name</label><input id="plan-name" v-model="form.name" class="input" maxlength="100" required /></div>
        <div class="field"><label for="plan-price">Price (KES)</label><input id="plan-price" v-model="form.price" class="input" inputmode="decimal" placeholder="1500.00" required /></div>
        <div v-if="form.kind === 'pppoe'" class="field"><label for="plan-months">Billing period (calendar months)</label><input id="plan-months" v-model.number="form.period_months" class="input" type="number" min="1" max="12" required /></div>
        <div v-else class="field"><label for="plan-minutes">Access time (minutes)</label><input id="plan-minutes" v-model.number="form.duration_minutes" class="input" type="number" min="1" max="525600" required /></div>
        <div class="field"><label for="plan-down">Download speed (Mbps)</label><input id="plan-down" v-model="form.down_mbps" class="input" inputmode="decimal" required /></div>
        <div class="field"><label for="plan-up">Upload speed (Mbps)</label><input id="plan-up" v-model="form.up_mbps" class="input" inputmode="decimal" required /></div>
        <label class="check span-2"><input v-model="form.capped" type="checkbox" /> Fair use limit: slow down after a data cap</label>
        <template v-if="form.capped">
          <div class="field"><label for="plan-cap">Data cap (MB)</label><input id="plan-cap" v-model.number="form.data_cap_mb" class="input" type="number" min="1" required /></div>
          <div class="field"><label for="plan-fup-down">Speed after cap, download (Mbps)</label><input id="plan-fup-down" v-model="form.fup_down_mbps" class="input" inputmode="decimal" required /></div>
          <div class="field"><label for="plan-fup-up">Speed after cap, upload (Mbps)</label><input id="plan-fup-up" v-model="form.fup_up_mbps" class="input" inputmode="decimal" required /></div>
        </template>
        <template v-if="form.kind === 'pppoe'">
          <div class="field"><label for="plan-grace">Grace period after expiry (days)</label><input id="plan-grace" v-model.number="form.grace_days" class="input" type="number" min="0" max="30" required /></div>
          <label class="check span-2"><input v-model="form.grace_reduced" type="checkbox" /> Reduced speed during grace (otherwise full speed)</label>
          <template v-if="form.grace_reduced">
            <div class="field"><label for="plan-grace-down">Grace speed, download (Mbps)</label><input id="plan-grace-down" v-model="form.grace_down_mbps" class="input" inputmode="decimal" required /></div>
            <div class="field"><label for="plan-grace-up">Grace speed, upload (Mbps)</label><input id="plan-grace-up" v-model="form.grace_up_mbps" class="input" inputmode="decimal" required /></div>
          </template>
        </template>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save plan' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="clearForm">Cancel</button>
      </div>
    </form>
    </AppDialog>

    <div v-if="tab === 'plans'" class="card card-flush">
      <div class="card-header">
        <h2>Plans</h2>
        <div class="actions">
          <input v-model="find" class="input" type="search" placeholder="Search plans" aria-label="Search plans" maxlength="64" />
          <select v-model="kindFilter" class="input" aria-label="Filter by kind">
            <option value="">All kinds</option>
            <option value="pppoe">Monthly</option>
            <option value="hotspot">Hotspot</option>
          </select>
          <label class="check"><input v-model="showRetired" type="checkbox" /> Show retired</label>
          <template v-if="canManage">
            <button class="btn btn-sm" type="button" :disabled="busy || !services.pppoe_enabled" @click="openCreate('pppoe')">New monthly plan</button>
            <button class="btn btn-sm" type="button" :disabled="busy || !services.hotspot_enabled" @click="openCreate('hotspot')">New hotspot plan</button>
          </template>
        </div>
      </div>
      <div v-if="canManage && picked.length" class="card-content form-grid">
        <p class="description">{{ picked.length }} plan(s) selected. Set the same speed on all of them.</p>
        <div class="field"><label for="batch-down">Download (Mbps)</label><input id="batch-down" v-model="batch.down_mbps" class="input" inputmode="decimal" /></div>
        <div class="field"><label for="batch-up">Upload (Mbps)</label><input id="batch-up" v-model="batch.up_mbps" class="input" inputmode="decimal" /></div>
        <div class="actions">
          <button class="btn btn-sm" type="button" :disabled="busy" @click="applyBatch">Apply speeds</button>
          <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="picked = []">Clear selection</button>
        </div>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th v-if="canManage"><span class="sr-only">Select</span></th><th>Plan</th><th>Billing</th><th>Price</th><th>Speed</th><th>Fair use</th><th>Routers</th><th>Customers</th><th>Sold (30 days)</th><th v-if="canManage">Actions</th></tr></thead>
          <tbody>
            <tr v-for="plan in visible" :key="plan.id">
              <td v-if="canManage"><input v-if="!plan.retired_at" v-model="picked" type="checkbox" :value="plan.id" :disabled="busy" :aria-label="'Select ' + plan.name" /></td>
              <td><div class="cell-primary">{{ plan.name }}</div><div class="cell-secondary">{{ plan.kind === 'pppoe' ? 'Monthly' : 'Hotspot' }}{{ plan.retired_at ? ' · retired' : '' }}</div></td>
              <td>{{ describe(plan) }}<div v-if="plan.kind === 'pppoe'" class="cell-secondary">{{ plan.grace_days }} grace day(s)</div></td>
              <td>{{ formatKes(plan.price_minor) }}</td>
              <td>{{ speed(plan.down_kbps, plan.up_kbps) }}</td>
              <td>{{ plan.data_cap_mb ? `${plan.data_cap_mb.toLocaleString('en-KE')} MB, then ${speed(plan.fup_down_kbps ?? 0, plan.fup_up_kbps ?? 0)}` : 'None' }}</td>
              <td>{{ plan.router_count ? plan.router_count : 'Not assigned' }}</td>
              <td>
                <template v-if="plan.kind === 'pppoe'">{{ customers[plan.id] ?? 0 }}</template>
                <span v-else class="cell-secondary">n/a</span>
              </td>
              <td>
                <template v-if="plan.kind === 'hotspot'">{{ sales[plan.id]?.passes_sold ?? 0 }}<div v-if="sales[plan.id]?.last_sold_at" class="cell-secondary">last {{ formatTime(sales[plan.id]!.last_sold_at!) }}</div></template>
                <span v-else class="cell-secondary">n/a</span>
              </td>
              <td v-if="canManage">
                <div v-if="!plan.retired_at" class="actions">
                  <button v-if="canAssign" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="openAssign(plan)">Routers</button>
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="openEdit(plan)">Edit</button>
                  <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="retire(plan)">Retire</button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="!visible.length" :loading="loading" :text="plans.length && anyService ? 'No plans match.' : anyService ? 'No plans yet.' : 'Turn on a service on the Service setup tab to add plans.'" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 10px; }
.check { display: flex; gap: 8px; align-items: center; }
.wide { grid-column: 1 / -1; }
.sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
</style>
