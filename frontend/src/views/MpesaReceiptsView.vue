<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref } from 'vue'
import { ApiError, api, formatKes, formatTime, type Customer } from '../api'
import { can, session } from '../session'
import CustomerBillingDialog from '../components/CustomerBillingDialog.vue'
import AppDialog from '../components/AppDialog.vue'
import TabBar from '../components/TabBar.vue'
import { useTab } from '../tabs'

// Customer billing opens in a window over the receipt.
const billingFor = ref<{ id: string; name: string } | null>(null)

interface Receipt {
  id: string; environment: string; shortcode: string; trans_id: string; trans_time: string
  amount_minor: number; bill_ref: string | null
  verification: 'pending' | 'verified' | 'failed'; verified_via: string | null; verified_by: string | null
  verification_reason: string | null; evidence_ref: string | null; verified_at: string | null
  allocation: 'unmatched' | 'matched' | 'held' | 'dismissed'; hold_reason: string | null
  assigned_by: string | null; allocation_reason: string | null
  customer_id: string | null; payment_id: string | null; simulated_customer_id: string | null
  matched_at: string | null; attempts: number; last_error: string | null
  next_attempt_at: string; created_at: string
}
interface TrailLine { occurred_at: string; action: string; outcome: string; actor_user_id: string | null }
interface ReceiptPage { items: Receipt[]; total: number; limit: number; offset: number }
interface Detail { receipt: Receipt; trail: TrailLine[] }
interface Conflict {
  id: string; environment: string; trans_id: string; receipt_id: string; incoming_shortcode: string
  incoming_amount_minor: number; incoming_bill_ref: string | null; seen_count: number; state: string
  first_seen_at: string; last_seen_at: string
}
interface StateTotal { environment: string; verification: string; allocation: string; receipts: number; amount_minor: number }
interface Reconciliation {
  by_state: StateTotal[]; matched_minor: number; payments_minor: number; journal_1020_minor: number
  verified_unallocated: number; verified_unallocated_minor: number; open_conflicts: number; exceptions: string[]
}

const states = [
  { key: '', label: 'All receipts' },
  { key: 'unmatched', label: 'Unmatched' },
  { key: 'pending', label: 'Awaiting verification' },
  { key: 'failed', label: 'Verification failed' },
  { key: 'held', label: 'Held' },
  { key: 'matched', label: 'Matched' },
  { key: 'dismissed', label: 'Dismissed' },
]
const exceptionText: Record<string, string> = {
  matched_totals_differ: 'Matched receipts, payments and the M-Pesa journal account do not agree.',
  verified_receipts_unallocated: 'Verified receipts are waiting to be matched to a customer.',
  open_conflicts: 'Conflicting receipts are waiting for review.',
}
const actionText: Record<string, string> = {
  'mpesa.receipt.verify': 'Verified',
  'mpesa.receipt.status_failed': 'Verification failed',
  'mpesa.receipt.allocate': 'Matched to a customer and paid',
  'mpesa.receipt.hold': 'Held',
  'mpesa.receipt.release': 'Released',
  'mpesa.receipt.dismiss': 'Dismissed',
  'mpesa.receipt_conflict': 'Conflicting copy received',
  'mpesa.conflict.resolve': 'Conflict resolved',
}
const errorText: Record<string, string> = {
  allocation_failed: 'The last attempt to pay it failed and will be retried.',
  status_mismatch: "Safaricom's answer did not match this receipt.",
  status_unsuccessful: 'Safaricom did not report the transaction as successful.',
}
const holdText: Record<string, string> = {
  integration_disabled: 'M-Pesa is not switched on for live payments.',
  verification_failed: "Safaricom's answer did not match; a person must verify it with evidence.",
  retries_exhausted: 'Too many failed attempts; staff must look at it.',
}

interface StkRequest { id: string; order_id: string; state: string; amount_minor: number; phone_hint: string }
const stkRequests = ref<StkRequest[]>([])
const stkLoading = ref(false)
const stkError = ref('')
const stkLabels: Record<string, string> = {
  created: 'Preparing prompt', sent: 'Prompt sent', answered: 'Awaiting verification',
  expired: 'Expired — late receipts may arrive', failed: 'Prompt failed', simulated_paid: 'Test payment confirmed (sandbox)',
}
async function loadStk() {
  if (stkLoading.value) return
  stkLoading.value = true
  stkError.value = ''
  try { stkRequests.value = await api<StkRequest[]>('GET', '/mpesa/stk') }
  catch { stkRequests.value = []; stkError.value = 'Could not load STK requests. Try refreshing.' }
  finally { stkLoading.value = false }
}

const receipts = ref<Receipt[]>([])
const conflicts = ref<Conflict[]>([])
const summary = ref<Reconciliation | null>(null)
const filter = reactive({ state: 'unmatched', search: '' })
const pageSizes = [25, 50, 100]
const pageSize = ref(50)
const offset = ref(0)
const total = ref(0)
const listLoading = ref(false)
const listError = ref('')
let listGeneration = 0
let searchTimer: ReturnType<typeof setTimeout> | undefined
const selected = ref<Detail | null>(null)
const customers = ref<Customer[]>([])
const customerSearch = ref('')
const form = reactive({ customerId: '', reason: '', evidence: '' })
const busy = ref(false)
// A payer who is not a customer yet: create one and match the receipt to them in one step.
const showNew = ref(false)
const fresh = reactive({ name: '', phone: '', site: '' })
const canCreateCustomer = computed(() => can('customers.manage'))
const error = ref('')
const notice = ref('')

const tabs = [
  { key: 'receipts', label: 'Receipts' },
  { key: 'reconciliation', label: 'Reconciliation' },
  { key: 'stk', label: 'Hotspot prompts (sandbox)' },
]
const { tab, setTab } = useTab(() => tabs.map((t) => t.key))
const canVerify = computed(() => can('payments.verify'))
const canRecord = computed(() => can('payments.record'))
const me = computed(() => session.me?.user_id ?? '')

const rangeText = computed(() => {
  if (!total.value) return ''
  const first = offset.value + 1
  const last = Math.min(offset.value + receipts.value.length, total.value)
  return `Showing ${first}–${last} of ${total.value}`
})
const hasPrevious = computed(() => offset.value > 0)
const hasNext = computed(() => offset.value + receipts.value.length < total.value)
const searching = computed(() => filter.search.trim() !== '')

function message(e: unknown): string {
  return e instanceof ApiError || e instanceof Error ? e.message : String(e)
}

function verificationBadge(r: Receipt): { text: string; tone: string } {
  if (r.verification === 'verified') {
    return { text: r.verified_via === 'staff' ? 'Verified by a person' : 'Verified with Safaricom', tone: 'badge-success' }
  }
  if (r.verification === 'failed') return { text: 'Verification failed', tone: 'badge-destructive' }
  return { text: 'Awaiting verification', tone: 'badge-warning' }
}

function allocationBadge(r: Receipt): { text: string; tone: string } {
  switch (r.allocation) {
    case 'matched': return { text: 'Matched', tone: 'badge-success' }
    case 'held': return { text: 'Held', tone: 'badge-warning' }
    case 'dismissed': return { text: 'Dismissed', tone: 'badge-outline' }
    default: return { text: 'Unmatched', tone: 'badge-warning' }
  }
}

/** The receipts list. The server filters, searches, orders and counts; this keeps the criteria on failure. */
async function loadList() {
  const generation = ++listGeneration
  listLoading.value = true
  listError.value = ''
  try {
    const params = new URLSearchParams({ limit: String(pageSize.value), offset: String(offset.value) })
    if (filter.state) params.set('state', filter.state)
    const text = filter.search.trim()
    if (text) params.set('search', text)
    const page = await api<ReceiptPage>('GET', '/mpesa/receipts?' + params.toString())
    if (generation !== listGeneration) return
    // A page that emptied (for example after the last receipt moved on) steps back.
    if (!page.items.length && page.total > 0 && offset.value > 0) {
      offset.value = Math.floor((page.total - 1) / pageSize.value) * pageSize.value
      await loadList()
      return
    }
    receipts.value = page.items
    total.value = page.total
  } catch (e) {
    if (generation !== listGeneration) return
    receipts.value = []
    total.value = 0
    listError.value = message(e)
  } finally {
    if (generation === listGeneration) listLoading.value = false
  }
}

async function loadSide() {
  try {
    summary.value = await api<Reconciliation>('GET', '/mpesa/reconciliation')
    conflicts.value = await api<Conflict[]>('GET', '/mpesa/conflicts')
  } catch (e) {
    error.value = message(e)
  }
}

async function load() {
  error.value = ''
  await Promise.all([loadList(), loadSide(), loadStk()])
}

/** Any change of filter, search or page size starts again from the newest receipts. */
function restart() {
  offset.value = 0
  void loadList()
}
function onSearchInput() {
  clearTimeout(searchTimer)
  searchTimer = setTimeout(restart, 300)
}
function go(delta: number) {
  offset.value = Math.max(0, offset.value + delta * pageSize.value)
  void loadList()
}

async function open(id: string) {
  error.value = ''
  form.customerId = ''
  form.reason = ''
  form.evidence = ''
  customers.value = []
  customerSearch.value = ''
  showNew.value = false
  Object.assign(fresh, { name: '', phone: '', site: '' })
  try {
    selected.value = await api<Detail>('GET', `/mpesa/receipts/${id}`)
  } catch (e) {
    error.value = message(e)
  }
}

async function findCustomers() {
  const text = customerSearch.value.trim()
  if (text.length < 2) { customers.value = []; return }
  try {
    customers.value = await api<Customer[]>('GET', '/customers?status=active&limit=20&search=' + encodeURIComponent(text))
    form.customerId = customers.value[0]?.id ?? ''
  } catch (e) {
    error.value = message(e)
  }
}

async function act(path: string, body: Record<string, unknown>, done: string) {
  if (!selected.value) return
  const id = selected.value.receipt.id
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/mpesa/receipts/${id}/${path}`, body)
    notice.value = done
    await load()
    await open(id)
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

const verifyIt = () => act('verify', { evidence: form.evidence, reason: form.reason }, 'Verified. A different person must now match it to a customer.')
const assignIt = () => act('assign', { customer_id: form.customerId, reason: form.reason }, 'Matched. The customer was credited once.')
async function createAndAssign() {
  if (busy.value || !selected.value) return
  busy.value = true
  error.value = ''
  let made: Customer
  try {
    made = await api<Customer>('POST', '/customers', { name: fresh.name, phone: fresh.phone, email: null, site: fresh.site, notes: '' })
  } catch (e) {
    error.value = message(e)
    busy.value = false
    return
  }
  busy.value = false
  form.customerId = made.id
  customers.value = [made]
  if (!form.reason) form.reason = 'New customer created from this receipt'
  await assignIt()
}
const holdIt = () => act('hold', { reason: form.reason }, 'Held.')
const releaseIt = () => act('release', { reason: form.reason }, 'Released for matching.')
const dismissIt = () => act('dismiss', { reason: form.reason }, 'Dismissed. No money moved and the record is kept.')

async function resolve(item: Conflict) {
  const reason = window.prompt('Why is this conflict resolved? (3 to 500 characters)')
  if (!reason) return
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/mpesa/conflicts/${item.id}/resolve`, { reason })
    notice.value = 'Conflict resolved. The original receipt was not changed.'
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

const selectedReceipt = computed(() => selected.value?.receipt ?? null)
const verifiedByMe = computed(() => !!selectedReceipt.value && selectedReceipt.value.verified_by === me.value)
const live = computed(() => selectedReceipt.value?.environment === 'production')
const canVerifyIt = computed(() => canVerify.value && live.value && selectedReceipt.value?.verification !== 'verified')
const canAssignIt = computed(() => canRecord.value && live.value && selectedReceipt.value?.verification === 'verified'
  && selectedReceipt.value?.allocation === 'unmatched')

onMounted(load)
onBeforeUnmount(() => clearTimeout(searchTimer))
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>M-Pesa receipts</h1>
        <p class="description">Money received by M-Pesa, checked and matched to customers. A receipt only credits a wallet once it is verified, and a receipt is never edited or deleted. Sandbox receipts are practice only: they never move money.</p>
      </div>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error && !selectedReceipt" class="error-text" role="alert">{{ error }}</p>
    <TabBar :tabs="tabs" :model-value="tab" label="M-Pesa sections" @update:model-value="setTab" />

    <div v-show="tab === 'stk'" class="card">
      <div class="card-header">
        <h2>Hotspot STK requests (sandbox)</h2>
        <p class="description">Latest 100 requests. Test confirmations do not credit wallets, create financial entries or activate internet access.</p>
        <button type="button" :disabled="stkLoading" @click="loadStk">{{ stkLoading ? 'Loading…' : 'Refresh STK requests' }}</button>
      </div>
      <div class="card-content">
        <p v-if="stkError" class="error-text" role="alert">{{ stkError }}</p>
        <p v-else-if="!stkLoading && !stkRequests.length" class="description">No STK requests yet.</p>
        <div v-else class="table-wrap">
          <table>
            <thead><tr><th>Request</th><th>Order</th><th>Phone ending</th><th>Amount</th><th>Status</th></tr></thead>
            <tbody>
              <tr v-for="request in stkRequests" :key="request.id">
                <td>{{ request.id }}</td><td>{{ request.order_id }}</td>
                <td>••••{{ request.phone_hint }}</td><td>{{ formatKes(request.amount_minor) }}</td>
                <td>{{ stkLabels[request.state] ?? 'Unknown status' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div v-if="summary" v-show="tab === 'reconciliation'" class="card">
      <div class="card-header"><h2>Reconciliation, last 30 days</h2></div>
      <div class="card-content">
        <p v-for="code in summary.exceptions" :key="code" class="error-text" role="alert">{{ exceptionText[code] ?? code }}</p>
        <p v-if="!summary.exceptions.length" class="description">Everything adds up.</p>
        <div class="table-wrap">
          <table>
            <tbody>
              <tr><td>Matched receipts</td><td>{{ formatKes(summary.matched_minor) }}</td></tr>
              <tr><td>Payments created from them</td><td>{{ formatKes(summary.payments_minor) }}</td></tr>
              <tr><td>Debited to the M-Pesa account in the journal</td><td>{{ formatKes(summary.journal_1020_minor) }}</td></tr>
              <tr><td>Verified, not yet matched</td><td>{{ summary.verified_unallocated }} ({{ formatKes(summary.verified_unallocated_minor) }})</td></tr>
              <tr><td>Open conflicts</td><td>{{ summary.open_conflicts }}</td></tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div v-if="conflicts.some((c) => c.state === 'open')" v-show="tab === 'receipts'" class="card">
      <div class="card-header"><h2>Conflicting receipts</h2><p class="description">The same M-Pesa receipt number arrived again with different details. The first copy stands; nothing was overwritten.</p></div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Receipt</th><th>Environment</th><th>Second copy says</th><th>Times seen</th><th><span class="sr-only">Actions</span></th></tr></thead>
          <tbody>
            <tr v-for="c in conflicts.filter((x) => x.state === 'open')" :key="c.id">
              <td><button class="btn btn-outline btn-sm" type="button" @click="open(c.receipt_id)">{{ c.trans_id }}</button></td>
              <td><span :class="['badge', c.environment === 'production' ? 'badge-outline' : 'badge-warning']">{{ c.environment === 'production' ? 'Live' : 'Sandbox' }}</span></td>
              <td>{{ formatKes(c.incoming_amount_minor) }} to {{ c.incoming_shortcode }}<span v-if="c.incoming_bill_ref">, account "{{ c.incoming_bill_ref }}"</span></td>
              <td>{{ c.seen_count }}</td>
              <td><button v-if="canVerify" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="resolve(c)">Resolve…</button></td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div v-show="tab === 'receipts'" class="card">
      <div class="card-header"><h2>Receipts</h2></div>
      <div class="card-content form-grid">
        <div class="field"><label for="rc-state">Show</label>
          <select id="rc-state" v-model="filter.state" class="input" @change="restart">
            <option v-for="s in states" :key="s.key" :value="s.key">{{ s.label }}</option>
          </select></div>
        <div class="field"><label for="rc-search">Search all receipts</label>
          <input id="rc-search" v-model="filter.search" class="input" type="search" maxlength="64" placeholder="Receipt number, account, amount" @input="onSearchInput" /></div>
        <div class="field"><label for="rc-size">Per page</label>
          <select id="rc-size" v-model.number="pageSize" class="input" @change="restart">
            <option v-for="n in pageSizes" :key="n" :value="n">{{ n }}</option>
          </select></div>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Receipt</th><th>Amount</th><th class="col-wide">Paid to</th><th class="col-wide">Account typed</th><th>Verification</th><th>Matching</th><th><span class="sr-only">Open</span></th></tr></thead>
          <tbody>
            <tr v-for="r in receipts" :key="r.id">
              <td>
                <div class="cell-primary">{{ r.trans_id }}</div>
                <div class="cell-secondary">{{ formatTime(r.trans_time) }}</div>
                <div class="cell-secondary col-narrow">{{ r.shortcode }} · account {{ r.bill_ref || 'none' }}</div>
                <span v-if="r.environment !== 'production'" class="badge badge-warning col-narrow">Sandbox: practice only</span>
              </td>
              <td>{{ formatKes(r.amount_minor) }}</td>
              <td class="col-wide">
                {{ r.shortcode }}
                <span v-if="r.environment !== 'production'" class="badge badge-warning">Sandbox: practice only</span>
              </td>
              <td class="col-wide">{{ r.bill_ref || 'none' }}</td>
              <td><span :class="['badge', verificationBadge(r).tone]">{{ verificationBadge(r).text }}</span></td>
              <td>
                <span :class="['badge', allocationBadge(r).tone]">{{ allocationBadge(r).text }}</span>
                <div v-if="r.hold_reason" class="cell-secondary">{{ holdText[r.hold_reason] ?? r.hold_reason }}</div>
              </td>
              <td><button class="btn btn-outline btn-sm" type="button" @click="open(r.id)">Open</button></td>
            </tr>
          </tbody>
        </table>
        <p v-if="listLoading" class="empty" role="status">Loading…</p>
        <div v-else-if="listError" class="empty" role="alert">
          <p class="error-text">Could not load receipts: {{ listError }}</p>
          <button class="btn btn-outline btn-sm" type="button" @click="loadList()">Try again</button>
        </div>
        <p v-else-if="!receipts.length" class="empty">{{ searching ? 'No receipts match your search.' : 'No receipts here.' }}</p>
      </div>
      <div class="card-content pager">
        <span class="description" aria-live="polite">{{ rangeText }}</span>
        <div class="actions">
          <button class="btn btn-outline btn-sm" type="button" :disabled="listLoading || !hasPrevious" @click="go(-1)">Previous</button>
          <button class="btn btn-outline btn-sm" type="button" :disabled="listLoading || !hasNext" @click="go(1)">Next</button>
        </div>
      </div>
    </div>

    <AppDialog v-if="selectedReceipt" wide :title="'Receipt ' + selectedReceipt.trans_id" @close="selected = null">
    <div class="stack" data-testid="receipt-detail">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="description">
        {{ formatKes(selectedReceipt.amount_minor) }}, paid to {{ selectedReceipt.shortcode }} on {{ formatTime(selectedReceipt.trans_time) }}.
        <span v-if="!live"><strong>Sandbox: practice only. This can never credit a customer.</strong></span>
      </p>
      <div class="stack">
        <div class="table-wrap">
          <table>
            <tbody>
              <tr><td>Verification</td><td><span :class="['badge', verificationBadge(selectedReceipt).tone]">{{ verificationBadge(selectedReceipt).text }}</span>
                <span v-if="selectedReceipt.verified_at"> on {{ formatTime(selectedReceipt.verified_at) }}</span></td></tr>
              <tr v-if="selectedReceipt.evidence_ref"><td>Evidence</td><td>{{ selectedReceipt.evidence_ref }}</td></tr>
              <tr v-if="selectedReceipt.verification_reason"><td>Reason given</td><td>{{ selectedReceipt.verification_reason }}</td></tr>
              <tr><td>Matching</td><td><span :class="['badge', allocationBadge(selectedReceipt).tone]">{{ allocationBadge(selectedReceipt).text }}</span>
                <span v-if="selectedReceipt.hold_reason"> {{ holdText[selectedReceipt.hold_reason] ?? selectedReceipt.hold_reason }}</span></td></tr>
              <tr v-if="selectedReceipt.customer_id"><td>Customer</td><td><a href="#" @click.prevent="billingFor = { id: selectedReceipt.customer_id ?? '', name: 'Customer' }">Open billing</a></td></tr>
              <tr v-if="selectedReceipt.simulated_customer_id"><td>Would have gone to</td><td><a href="#" @click.prevent="billingFor = { id: selectedReceipt.simulated_customer_id ?? '', name: 'Customer' }">This customer (practice run only)</a></td></tr>
              <tr v-if="selectedReceipt.allocation_reason"><td>Reason</td><td>{{ selectedReceipt.allocation_reason }}</td></tr>
              <tr><td>Attempts</td><td>{{ selectedReceipt.attempts }}
                <span v-if="selectedReceipt.last_error">, last problem: {{ errorText[selectedReceipt.last_error] ?? selectedReceipt.last_error }}</span>
                <span v-if="selectedReceipt.allocation === 'unmatched' && selectedReceipt.verification !== 'failed'">, next look {{ formatTime(selectedReceipt.next_attempt_at) }}</span></td></tr>
            </tbody>
          </table>
        </div>

        <form v-if="canVerifyIt" class="form-grid" @submit.prevent="verifyIt">
          <p class="description">Verify by hand only when Safaricom's own answer cannot be had. You need independent evidence, such as a statement you downloaded yourself. Anyone who has set this ISP's M-Pesa credentials is refused.</p>
          <div class="field"><label for="v-evidence">Evidence</label><input id="v-evidence" v-model="form.evidence" class="input" maxlength="200" placeholder="Where you saw it, for example statement line 14" required /></div>
          <div class="field"><label for="v-reason">Reason</label><input id="v-reason" v-model="form.reason" class="input" maxlength="500" required /></div>
          <div class="actions"><button class="btn" type="submit" :disabled="busy">Verify this receipt</button></div>
        </form>

        <form v-if="canAssignIt" class="form-grid" @submit.prevent="assignIt">
          <p v-if="verifiedByMe" class="error-text">You verified this receipt, so someone else must match it to a customer.</p>
          <div class="field"><label for="a-search">Find the customer (name, account number or phone)</label>
            <input id="a-search" v-model="customerSearch" class="input" @input="findCustomers" /></div>
          <div class="field"><label for="a-customer">Customer</label>
            <select id="a-customer" v-model="form.customerId" class="input" required>
              <option v-for="c in customers" :key="c.id" :value="c.id">{{ c.name }}, account {{ c.account_number }}</option>
            </select></div>
          <div class="field"><label for="a-reason">Why this customer</label><input id="a-reason" v-model="form.reason" class="input" maxlength="500" required /></div>
          <div class="actions">
            <button class="btn" type="submit" :disabled="busy || verifiedByMe || !form.customerId">Match and credit</button>
            <button v-if="canCreateCustomer && !showNew" class="btn btn-outline" type="button" :disabled="busy || verifiedByMe" @click="showNew = true">Not a customer yet? Create one</button>
          </div>
        </form>
        <form v-if="canAssignIt && canCreateCustomer && showNew" class="form-grid" @submit.prevent="createAndAssign">
          <p class="description">Creates the customer and matches this receipt to them in one step. Check the name and number with the payer first.</p>
          <div class="field"><label for="n-name">Name</label><input id="n-name" v-model="fresh.name" class="input" maxlength="100" required /></div>
          <div class="field"><label for="n-phone">Mobile number</label><input id="n-phone" v-model="fresh.phone" class="input" inputmode="tel" maxlength="20" required /></div>
          <div class="field"><label for="n-site">Site (optional)</label><input id="n-site" v-model="fresh.site" class="input" maxlength="100" /></div>
          <div class="field"><label for="n-reason">Why this customer</label><input id="n-reason" v-model="form.reason" class="input" maxlength="500" placeholder="New customer created from this receipt" /></div>
          <div class="actions"><button class="btn" type="submit" :disabled="busy || verifiedByMe || !fresh.name.trim() || !fresh.phone.trim()">Create customer and match</button><button class="btn btn-outline" type="button" :disabled="busy" @click="showNew = false">Cancel</button></div>
        </form>

        <form v-if="canRecord && ['unmatched', 'held'].includes(selectedReceipt.allocation)" class="form-grid" @submit.prevent>
          <div class="field"><label for="q-reason">Reason (for holding, releasing or dismissing)</label>
            <input id="q-reason" v-model="form.reason" class="input" maxlength="500" /></div>
          <div class="actions">
            <button v-if="selectedReceipt.allocation === 'unmatched'" class="btn btn-outline" type="button" :disabled="busy" @click="holdIt">Hold</button>
            <button v-if="selectedReceipt.allocation === 'held'" class="btn btn-outline" type="button" :disabled="busy" @click="releaseIt">Release</button>
            <button class="btn btn-outline" type="button" :disabled="busy" @click="dismissIt">Not ours: dismiss</button>
          </div>
        </form>

        <div>
          <h3>History</h3>
          <ul class="trail">
            <li v-for="(line, i) in selected?.trail" :key="i">
              {{ formatTime(line.occurred_at) }}: {{ actionText[line.action] ?? line.action }}
              <span v-if="line.actor_user_id === me">(you)</span>
              <span v-else-if="!line.actor_user_id">(automatic)</span>
            </li>
          </ul>
          <p v-if="!selected?.trail.length" class="empty">Nothing yet.</p>
        </div>
        <div class="dialog-actions"><button class="btn btn-outline" type="button" @click="selected = null">Close</button></div>
      </div>
    </div>
    </AppDialog>
    <CustomerBillingDialog v-if="billingFor" :customer-id="billingFor.id" :name="billingFor.name" @close="billingFor = null" />
  </div>
</template>

<style scoped>
.pager { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; }
.col-narrow { display: none; }
@media (max-width: 640px) {
  .col-wide { display: none; }
  .col-narrow { display: block; }
  .pager { flex-direction: column; align-items: stretch; }
  .pager .actions { justify-content: space-between; }
}
</style>
