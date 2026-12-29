<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { api, ApiError, formatTime, type Customer, type Member } from '../api'
import AppDialog from '../components/AppDialog.vue'
import { can, session } from '../session'
import { copyText } from '../support'
import { label, nextStatuses, priorities, slaBadge, slaText, type TicketCategory, type TicketDetail, type TicketStatus, type TicketPriority } from '../tickets'
// The page, or (embedded) a window opened over a list; the window passes the ticket id.
const props = defineProps<{ ticketId?: string; embedded?: boolean }>()
const route = useRoute()
const id = computed(() => props.ticketId ?? String(route.params.id))
const detail = ref<TicketDetail | null>(null)
const categories = ref<TicketCategory[]>([])
const staff = ref<Member[]>([])
const customer = ref<Customer | null>(null)
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const message = ref('')
const visibility = ref<'public' | 'internal'>('public')
const status = ref<TicketStatus>('open')
const priority = ref<TicketPriority>('normal')
const category = ref('')
const assignee = ref('')
const callback = ref<string | null>(null)
const callbackBusy = ref(false)
let generation = 0
let mounted = true
const ticket = computed(() => detail.value?.ticket)
const manager = computed(() => can('tickets.manage'))
const own = computed(() => !!ticket.value && ticket.value.assignee_user_id === session.me?.user_id)
const writer = computed(() => manager.value || (can('tickets.internal') && own.value))
const statusChoices = computed(() => ticket.value ? nextStatuses(ticket.value, manager.value) : [])
const activeStaff = computed(() => staff.value.filter(m => m.membership_status === 'active' && m.account_status === 'active'))
const timeline = computed(() => [
  ...(detail.value?.messages ?? []).filter(m => m.visibility === 'public' || can('tickets.internal')).map(m => ({ id:m.id, at:m.created_at, title:m.visibility === 'internal' ? 'Internal note' : label(m.author_kind) + ' message', text:m.body, actor:m.author_user_id, internal:m.visibility === 'internal' })),
  ...(detail.value?.events ?? []).filter(e => e.kind !== 'note_added' || can('tickets.internal')).map(e => ({ id:e.id, at:e.created_at, title:label(e.kind), text:[e.from_value,e.to_value].filter(Boolean).join(' → '), actor:e.actor_user_id, internal:e.kind === 'note_added' })),
].sort((a,b) => a.at.localeCompare(b.at) || a.id.localeCompare(b.id)))
function name(user: string | null) { return user ? staff.value.find(m => m.user_id === user)?.display_name ?? (user === session.me?.user_id ? 'You' : user) : 'System / customer' }
async function load() {
  const request = ++generation
  const tenant = session.me?.active_tenant?.id
  const target = id.value
  loading.value = true; error.value = ''
  try {
    const [data,cats,users] = await Promise.all([
      api<TicketDetail>('GET', '/tickets/' + encodeURIComponent(target)),
      api<TicketCategory[]>('GET', '/tickets/categories'),
      can('users.read') ? api<Member[]>('GET', '/users').catch(() => []) : Promise.resolve([]),
    ])
    if (!mounted || request !== generation || tenant !== session.me?.active_tenant?.id) return
    detail.value = data; categories.value = cats; staff.value = users
    status.value = data.ticket.status; priority.value = data.ticket.priority; category.value = data.ticket.category_id; assignee.value = data.ticket.assignee_user_id ?? ''
    if (data.ticket.customer_id && can('customers.read')) {
      const row = await api<Customer>('GET', '/customers/' + data.ticket.customer_id).catch(() => null)
      if (request === generation && mounted) customer.value = row
    }
  } catch (e) { if (request === generation) { detail.value = null; error.value = e instanceof Error ? e.message : String(e) } }
  finally { if (request === generation) loading.value = false }
}
async function mutate(method: string, suffix: string, payload: unknown, done: string, clear = false) {
  if (busy.value || !ticket.value || !mounted) return
  const tenant = session.me?.active_tenant?.id
  const target = id.value
  const valid = () => mounted && tenant === session.me?.active_tenant?.id && target === id.value
  busy.value = true; error.value = ''; notice.value = ''
  try {
    await api(method, '/tickets/' + encodeURIComponent(target) + suffix, payload)
    if (!valid()) return
    if (clear) { message.value = ''; visibility.value = 'public' }
    notice.value = done
    await load()
  } catch (e) {
    if (!valid()) return
    if (e instanceof ApiError && e.status === 409) { await load(); if (valid()) error.value = e.message + ' Review the latest ticket before retrying.' }
    else error.value = e instanceof Error ? e.message : String(e)
  } finally { busy.value = false }
}
function save() {
  if (!ticket.value || !writer.value) return
  const body: Record<string, unknown> = { revision:ticket.value.revision, status:status.value }
  if (manager.value) { if (priority.value !== ticket.value.priority) body.priority = priority.value; if (category.value !== ticket.value.category_id) body.category_id = category.value }
  void mutate('PATCH','',body,'Ticket updated.')
}
async function showCallback() {
  if (callbackBusy.value || !ticket.value || !manager.value) return
  callbackBusy.value = true
  try {
    const result = await api<{ phone: string }>('GET', `/tickets/${ticket.value.id}/callback`)
    if (mounted) callback.value = result.phone
  } catch (e) {
    if (mounted) error.value = e instanceof Error ? e.message : String(e)
  } finally { callbackBusy.value = false }
}
function assign() { if (ticket.value && can('tickets.assign')) void mutate('POST','/assign',{ revision:ticket.value.revision, assignee_user_id:assignee.value || null },'Assignment updated.') }
function reply() { if (writer.value && message.value.trim() && (visibility.value === 'public' || can('tickets.internal'))) void mutate('POST','/messages',{ body:message.value.trim(),visibility:visibility.value },visibility.value === 'internal' ? 'Internal note added.' : 'Reply added.',true) }
function reset() { generation++; detail.value = null; customer.value = null; staff.value = []; categories.value = []; message.value = ''; visibility.value = 'public'; notice.value = ''; void load() }
watch([id, () => session.me?.active_tenant?.id], reset)
onMounted(load)
onUnmounted(() => { mounted = false; generation++ })
</script>
<template>
  <div v-if="can('tickets.read')" :class="embedded ? 'stack' : 'page'">
    <div class="page-head"><div><RouterLink v-if="!embedded" to="/tickets" class="muted">← Support tickets</RouterLink><h1 v-if="ticket">#{{ ticket.number }} · {{ ticket.subject }}</h1><h1 v-else>Ticket details</h1></div><button class="btn btn-outline" type="button" :disabled="busy || loading" @click="load">Refresh</button></div>
    <p v-if="error" role="alert" class="error-text">{{ error }}</p><p v-if="notice" role="status" class="notice">{{ notice }}</p>
    <p v-if="loading && !ticket" class="empty">Loading ticket…</p>
    <template v-if="ticket">
      <div class="card"><div class="card-header"><h2>Ticket information</h2><span class="badge badge-outline">{{ label(ticket.status) }}</span></div><div class="card-content facts">
        <div><span class="muted">Customer</span><strong>{{ customer ? customer.name + ' · ' + customer.account_number : ticket.customer_id ?? 'Unlinked' }}</strong><RouterLink v-if="customer && can('billing.read')" :to="'/customers/' + customer.id + '/billing'">Customer billing</RouterLink></div>
        <div><span class="muted">Priority</span><strong>{{ ticket.priority }}</strong></div><div><span class="muted">Category</span><strong>{{ categories.find(c => c.id === ticket?.category_id)?.name ?? '—' }}</strong></div>
        <div><span class="muted">Assigned to</span><strong>{{ ticket.assignee_user_id ? name(ticket.assignee_user_id) : 'Unassigned' }}</strong></div>
        <div><span class="muted">Created</span><strong>{{ formatTime(ticket.created_at) }}</strong></div><div><span class="muted">Updated</span><strong>{{ formatTime(ticket.updated_at) }}</strong></div><div><span class="muted">Source</span><strong>{{ ticket.source }}</strong></div><div v-if="ticket.source === 'portal' && manager"><span class="muted">Callback number</span><button class="btn btn-outline btn-sm" type="button" :disabled="callbackBusy" @click="showCallback">{{ callbackBusy ? 'Opening…' : 'Show number' }}</button></div>
        <div v-if="ticket.sla_state"><span class="muted">Deadline</span><strong><span class="badge" :class="slaBadge(ticket.sla_state)">{{ slaText(ticket.sla_state) }}</span></strong></div>
        <div v-if="ticket.first_response_due_at && !ticket.first_responded_at && ticket.status !== 'closed'"><span class="muted">Reply due</span><strong>{{ formatTime(ticket.first_response_due_at) }}</strong></div>
        <div v-if="ticket.resolution_due_at && !['resolved','closed'].includes(ticket.status)"><span class="muted">Resolve by</span><strong>{{ formatTime(ticket.resolution_due_at) }}</strong></div>
        <div><span class="muted">First response</span><strong>{{ ticket.first_responded_at ? formatTime(ticket.first_responded_at) : 'Not yet' }}</strong></div>
        <div v-if="ticket.router_id"><span class="muted">Router ID</span><strong>{{ ticket.router_id }}</strong></div><div v-if="ticket.subscription_id"><span class="muted">Subscription ID</span><strong>{{ ticket.subscription_id }}</strong></div><div v-if="ticket.order_id"><span class="muted">Order ID</span><strong>{{ ticket.order_id }}</strong></div>
      </div></div>
      <div v-if="writer || can('tickets.assign')" class="card"><div class="card-header"><h2>Manage ticket</h2></div>
        <form v-if="writer" class="card-content form-grid" @submit.prevent="save">
          <div class="field"><label for="td-status">Status</label><select id="td-status" v-model="status" class="input"><option v-for="s in statusChoices" :key="s" :value="s">{{ label(s) }}</option></select></div>
          <div v-if="manager" class="field"><label for="td-priority">Priority</label><select id="td-priority" v-model="priority" class="input"><option v-for="p in priorities" :key="p">{{ p }}</option></select></div>
          <div v-if="manager" class="field"><label for="td-category">Category</label><select id="td-category" v-model="category" class="input"><option v-for="c in categories.filter(c => c.active || c.id === ticket?.category_id)" :key="c.id" :value="c.id">{{ c.name }}</option></select></div>
          <button class="btn" type="submit" :disabled="busy || loading">Save changes</button>
        </form>
        <form v-if="can('tickets.assign')" class="card-content form-grid" @submit.prevent="assign"><div class="field"><label for="td-assignee">Assign staff</label><select id="td-assignee" v-model="assignee" class="input"><option value="">Unassigned</option><option v-if="ticket.assignee_user_id && !activeStaff.some(m => m.user_id === ticket?.assignee_user_id)" :value="ticket.assignee_user_id">{{ name(ticket.assignee_user_id) }}</option><option v-for="m in activeStaff" :key="m.user_id" :value="m.user_id">{{ m.display_name }} · {{ m.role }}</option><option v-if="session.me && !activeStaff.some(m => m.user_id === session.me?.user_id) && ticket.assignee_user_id !== session.me.user_id" :value="session.me.user_id">Assign to me</option></select></div><button class="btn btn-outline" type="submit" :disabled="busy || loading">Save assignment</button></form>
      </div>
      <div class="card"><div class="card-header"><h2>Conversation and activity</h2></div><div class="card-content timeline">
        <article v-for="item in timeline" :key="item.id" class="entry" :class="{ internal:item.internal }"><div class="actions"><strong>{{ item.title }}</strong><span v-if="item.internal" class="badge badge-warning">Staff only</span><span class="muted">{{ formatTime(item.at) }}</span></div><p class="muted">{{ name(item.actor) }}</p><p v-if="item.text" class="body">{{ item.text }}</p></article>
        <p v-if="!timeline.length" class="empty">No activity yet.</p>
      </div>
      <form v-if="writer && ticket.status !== 'closed'" class="card-content stack" @submit.prevent="reply"><div class="field"><label for="td-visibility">Message visibility</label><select id="td-visibility" v-model="visibility" class="input"><option value="public">Public reply</option><option v-if="can('tickets.internal')" value="internal">Internal note — staff only</option></select></div><div class="field"><label for="td-message">Message</label><textarea id="td-message" v-model="message" class="input text-area" maxlength="4000" required rows="5" /></div><button type="submit" class="btn" :disabled="busy || loading || !message.trim()">{{ visibility === 'internal' ? 'Add internal note' : 'Send reply' }}</button></form>
      <p v-else class="card-content muted">{{ ticket.status === 'closed' ? 'This ticket is closed.' : 'Read-only access to this ticket.' }}</p>
      </div>
    </template>
    <AppDialog v-if="callback !== null" title="Callback number" @close="callback = null">
      <p class="muted">Given by the customer and verified by text message. Use it only to follow up this request.</p>
      <p><strong class="mono">{{ callback }}</strong></p>
      <div class="actions"><button class="btn btn-outline" type="button" @click="copyText(callback ?? '')">Copy</button><button class="btn" type="button" @click="callback = null">Close</button></div>
    </AppDialog>
  </div>
  <p v-else class="error-text" role="alert">You do not have permission to read tickets.</p>
</template>
<style scoped>
.facts { display:grid; grid-template-columns:repeat(auto-fit,minmax(180px,1fr)); gap:16px; }
.facts>div { display:grid; gap:4px; overflow-wrap:anywhere; }
.timeline,.stack { display:grid; gap:12px; }
.entry { padding:12px; border:1px solid var(--border); border-radius:var(--radius-md); overflow-wrap:anywhere; }
.entry.internal { border-color:var(--warning); background:color-mix(in srgb,var(--warning) 6%,var(--card)); }
.entry p { margin:6px 0 0; }.body { white-space:pre-wrap; }
.actions { display:flex; gap:8px; flex-wrap:wrap; align-items:center; }
.text-area { height:auto; padding:10px; resize:vertical; }
</style>
