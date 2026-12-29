<script setup lang="ts">
import Empty from '../components/Empty.vue'
import { notify } from '../ui'
import { onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, formatTime, type Member, type RouterInventory } from '../api'
import { can, session } from '../session'
import { label, priorities, slaBadge, slaText, statuses, type Ticket, type TicketCategory, type TicketPage, type TicketSummary } from '../tickets'
import TicketCreate from '../components/TicketCreate.vue'
// Used as the page, or (embedded) inside a window opened from a customer.
const props = defineProps<{ customerId?: string; embedded?: boolean; create?: boolean }>()
const emit = defineEmits<{ open: [id: string] }>()
const route = useRoute()
const router = useRouter()
const rows = ref<Ticket[]>([])
const categories = ref<TicketCategory[]>([])
const members = ref<Member[]>([])
const routers = ref<RouterInventory[]>([])
const summary = ref<TicketSummary | null>(null)
const filters = reactive({ search: '', status: '', priority: '', category: '', assignee: '', customer_id: props.customerId ?? (typeof route.query.customer_id === 'string' ? route.query.customer_id : ''), router_id: '', source: '', sort: 'updated', overdue: '' })
const pageSize = ref(25)
const offset = ref(0)
const total = ref(0)
const loading = ref(false)
const error = ref('')
const showCreate = ref((props.create || (!props.embedded && route.query.create === '1')) && can('tickets.manage'))
let generation = 0
let metadataGeneration = 0
let timer: ReturnType<typeof setTimeout> | undefined
async function load() {
  const request = ++generation
  const tenant = session.me?.active_tenant?.id
  loading.value = true; error.value = ''
  const params = new URLSearchParams({ limit: String(pageSize.value), offset: String(offset.value) })
  for (const [key, value] of Object.entries(filters)) if (value.trim()) params.set(key, value.trim())
  try {
    const result = await api<TicketPage>('GET', '/tickets?' + params)
    if (request !== generation || tenant !== session.me?.active_tenant?.id) return
    rows.value = result.items; total.value = result.total
  } catch (e) { if (request === generation) { error.value = e instanceof Error ? e.message : String(e) } }
  finally { if (request === generation) loading.value = false }
}
async function metadata() {
  const request = ++metadataGeneration
  const tenant = session.me?.active_tenant?.id
  try {
    const [cats, counts, staff, inventory] = await Promise.all([
      api<TicketCategory[]>('GET', '/tickets/categories'), api<TicketSummary>('GET', '/tickets/summary'),
      can('users.read') ? api<Member[]>('GET', '/users').catch(() => []) : Promise.resolve([]),
      can('routers.read') ? api<RouterInventory[]>('GET', '/routers').catch(() => []) : Promise.resolve([]),
    ])
    if (request !== metadataGeneration || tenant !== session.me?.active_tenant?.id) return
    categories.value = cats; summary.value = counts; members.value = staff; routers.value = inventory
  } catch (e) { if (request === metadataGeneration) error.value = e instanceof Error ? e.message : String(e) }
}
function refresh() { clearTimeout(timer); void load(); void metadata() }
function schedule() {
  generation++; rows.value = []; loading.value = true; offset.value = 0
  clearTimeout(timer); timer = setTimeout(() => void load(), 300)
}
watch(filters, schedule)
watch(pageSize, schedule)
watch(() => route.query.customer_id, value => { if (props.embedded) return; filters.customer_id = typeof value === 'string' ? value : '' })
watch(() => route.query.create, value => { if (props.embedded) return; if (value === '1' && can('tickets.manage')) showCreate.value = true })
function clearFilters() { Object.assign(filters, { search:'', status:'', priority:'', category:'', assignee:'', customer_id:'', router_id:'', source:'', sort:'updated', overdue:'' }); void router.replace('/tickets') }
function page(delta: number) { clearTimeout(timer); offset.value = Math.max(0, offset.value + delta * pageSize.value); void load() }
function name(id: string | null) { return id ? members.value.find(m => m.user_id === id)?.display_name ?? id : 'Unassigned' }
function created(ticket: Ticket) { notify('success','created'); showCreate.value = false; if (props.embedded) emit('open', ticket.id); else void router.push('/tickets/' + ticket.id) }
function cancelCreate() { showCreate.value = false; if (!props.embedded && route.query.create) void router.replace({ query: { ...route.query, create: undefined } }) }
watch(() => session.me?.active_tenant?.id, () => { generation++; metadataGeneration++; rows.value = []; categories.value = []; members.value = []; routers.value = []; summary.value = null; showCreate.value = false; clearFilters(); refresh() })
onMounted(refresh)
onUnmounted(() => { generation++; metadataGeneration++; clearTimeout(timer) })
</script>
<template>
  <div v-if="can('tickets.read')" :class="embedded ? 'stack' : 'page'">
    <div v-if="!embedded" class="page-head"><div><h1>Support tickets</h1><p class="muted">Track customer issues and support activity.</p></div><div class="actions"><button class="btn btn-outline" type="button" @click="refresh">Refresh</button><button v-if="can('tickets.manage')" class="btn" type="button" @click="showCreate = true">New ticket</button></div></div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div v-if="summary" class="summary"><button v-for="status in statuses" :key="status" class="card metric" :aria-pressed="filters.status === status" type="button" @click="filters.status = filters.status === status ? '' : status"><span>{{ label(status) }}</span><strong>{{ summary.by_status[status] ?? 0 }}</strong></button><button class="card metric" :aria-pressed="filters.overdue === 'true'" type="button" @click="filters.overdue = filters.overdue === 'true' ? '' : 'true'"><span>late</span><strong>{{ summary.overdue }}</strong></button></div>
    <TicketCreate v-if="showCreate && can('tickets.manage')" :customer-id="filters.customer_id || undefined" :categories="categories" @cancel="cancelCreate" @created="created" />
    <div class="card">
      <div class="card-header"><h2>Ticket queue</h2><span class="muted">{{ total }} tickets</span></div>
      <div class="card-content form-grid">
        <div class="field"><label for="ts-search">Search</label><input id="ts-search" v-model="filters.search" type="search" class="input" maxlength="64" placeholder="Number, subject, customer" /></div>
        <div class="field"><label for="ts-status">Status</label><select id="ts-status" v-model="filters.status" class="input"><option value="">All</option><option v-for="s in statuses" :key="s" :value="s">{{ label(s) }}</option></select></div>
        <div class="field"><label for="ts-priority">Priority</label><select id="ts-priority" v-model="filters.priority" class="input"><option value="">All</option><option v-for="p in priorities" :key="p">{{ p }}</option></select></div>
        <div class="field"><label for="ts-category">Category</label><select id="ts-category" v-model="filters.category" class="input"><option value="">All</option><option v-for="c in categories" :key="c.id" :value="c.id">{{ c.name }}</option></select></div>
        <div class="field"><label for="ts-assignee">Assignee</label><select id="ts-assignee" v-model="filters.assignee" class="input"><option value="">All</option><option value="me">Assigned to me</option><option value="unassigned">Unassigned</option><option v-for="m in members" :key="m.user_id" :value="m.user_id">{{ m.display_name }}</option></select></div>
        <div class="field"><label for="ts-customer">Customer ID</label><input id="ts-customer" v-model="filters.customer_id" class="input" maxlength="36" placeholder="All customers" /></div>
        <div class="field"><label for="ts-router">Router</label><select id="ts-router" v-model="filters.router_id" class="input"><option value="">All</option><option v-for="r in routers" :key="r.id" :value="r.id">{{ r.name }}</option></select></div>
        <div class="field"><label for="ts-source">Source</label><select id="ts-source" v-model="filters.source" class="input"><option value="">All</option><option value="staff">Staff</option><option value="portal">Portal</option><option value="system">System</option></select></div>
        <div class="field"><label for="ts-sort">Sort by</label><select id="ts-sort" v-model="filters.sort" class="input"><option value="updated">Recently updated</option><option value="created">Newest created</option><option value="priority">Highest priority</option><option value="due">Due soonest</option></select></div>
        <div class="field"><label for="ts-late">Deadline</label><select id="ts-late" v-model="filters.overdue" class="input"><option value="">All</option><option value="true">Late only</option></select></div>
        <button class="btn btn-outline" type="button" @click="clearFilters">Clear filters</button>
      </div>
      <div class="table-wrap"><table><thead><tr><th>Ticket</th><th>Status</th><th>Priority</th><th>Deadline</th><th>Category</th><th>Assignee</th><th>Updated</th></tr></thead><tbody>
        <tr v-for="row in rows" :key="row.id"><td><a v-if="embedded" href="#" class="cell-primary" @click.prevent="emit('open', row.id)">#{{ row.number }} · {{ row.subject }}</a><RouterLink v-else :to="'/tickets/' + row.id" class="cell-primary">#{{ row.number }} · {{ row.subject }}</RouterLink><div class="cell-secondary">{{ row.source }}</div></td><td><span class="badge badge-outline">{{ label(row.status) }}</span></td><td><span class="badge" :class="row.priority === 'urgent' ? 'badge-destructive' : row.priority === 'high' ? 'badge-warning' : 'badge-outline'">{{ row.priority }}</span></td><td><span v-if="row.sla_state" class="badge" :class="slaBadge(row.sla_state)">{{ slaText(row.sla_state) }}</span></td><td>{{ categories.find(c => c.id === row.category_id)?.name ?? '—' }}</td><td>{{ name(row.assignee_user_id) }}</td><td>{{ formatTime(row.updated_at) }}</td></tr>
      </tbody></table><Empty v-if="!rows.length" :loading="loading" text="No matching tickets." /></div>
      <div class="card-content actions"><label for="ts-size">Rows per page</label><select id="ts-size" v-model.number="pageSize" class="input"><option :value="25">25</option><option :value="50">50</option><option :value="100">100</option></select><button class="btn btn-outline" type="button" :disabled="loading || offset === 0" @click="page(-1)">Previous</button><span>{{ total ? offset + 1 : 0 }}–{{ Math.min(offset + rows.length, total) }} of {{ total }}</span><button class="btn btn-outline" type="button" :disabled="loading || offset + pageSize >= total" @click="page(1)">Next</button></div>
    </div>
  </div>
  <p v-else class="error-text" role="alert">You do not have permission to read tickets.</p>
</template>
<style scoped>
.actions { display:flex; flex-wrap:wrap; align-items:center; gap:8px; }
.summary { display:grid; grid-template-columns:repeat(auto-fit,minmax(120px,1fr)); gap:12px; }
.metric { text-align:left; padding:16px; border:0; cursor:pointer; font:inherit; }
.metric[aria-pressed=true]{outline:2px solid var(--ring);background:var(--accent)}
.metric strong { font-size:26px; }
td { overflow-wrap:anywhere; }
</style>
