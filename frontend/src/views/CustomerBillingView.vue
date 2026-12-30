<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import {
  ApiError, api, formatKes, formatTime, newKey, parseKes,
  type Customer, type Invoice, type Payment, type Plan, type RefundPreview,
  type ServicePeriod, type Subscription, type Wallet, type WalletMovement,
} from '../api'
import AppDialog from '../components/AppDialog.vue'
import TabBar from '../components/TabBar.vue'
import { can, session } from '../session'

// The page, or (embedded) a window opened from the customer list; the window passes the customer id.
const props = defineProps<{ customerRef?: string; embedded?: boolean }>()
const route = useRoute()
const customerId = computed(() => props.customerRef ?? String(route.params.id))
const customer = ref<Customer | null>(null)
// The last three texts sent to this customer: what kind, what became of it, when. Never the text or number.
type TextLine = { id: string; kind: string; state: string; created_at: string }
const texts = ref<TextLine[]>([])
const textKind: Record<string, string> = {
  payment_receipt: 'Payment receipt', hotspot_pass: 'Hotspot pass', test: 'Test message', invoice_due: 'Invoice due',
  invoice_overdue: 'Invoice overdue', subscription_expiry: 'Expiry reminder', campaign: 'Campaign', mpesa_alert: 'M-Pesa alert', network_alert: 'Network alert',
}
const textState: Record<string, string> = { queued: 'Waiting to send', sent: 'Sent', failed: 'Failed', skipped: 'Not sent' }
// This page also opens in a window over other pages, so its tab is kept here, not in the address.
const tabs = [
  { key: 'overview', label: 'Overview' },
  { key: 'billing', label: 'Invoices and periods' },
  { key: 'payments', label: 'Payments' },
  { key: 'followup', label: 'Pay later and texts' },
]
const tab = ref('overview')
// Pay-later promises: a customer who has promised to pay by a date is not suspended for non-payment until then.
type Promise_ = { id: string; promised_on: string; note: string; state: 'standing' | 'lapsed' | 'cancelled' }
const promises = ref<Promise_[]>([])
const promiseState: Record<string, string> = { standing: 'Standing', lapsed: 'Date passed', cancelled: 'Cancelled' }
const promising = ref(false)
const promiseForm = reactive({ promised_on: '', note: '' })
const standing = computed(() => promises.value.find((p) => p.state === 'standing'))
const nairobiToday = () => new Date(Date.now() + 3 * 3600_000).toISOString().slice(0, 10)
const nairobiLimit = () => new Date(Date.now() + 3 * 3600_000 + 14 * 86400_000).toISOString().slice(0, 10)
function openPromise() {
  promiseForm.promised_on = ''
  promiseForm.note = ''
  error.value = ''
  promising.value = true
}
async function savePromise() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/customers/${customerId.value}/promises`, { promised_on: promiseForm.promised_on, note: promiseForm.note })
    promising.value = false
    notice.value = 'Promise recorded. This customer will not be suspended for non-payment until that date.'
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}
async function cancelPromise(p: Promise_) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/promises/${p.id}/cancel`, {})
    notice.value = 'Promise cancelled. The normal rules apply again.'
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}
const subscription = ref<Subscription | null>(null)
const wallet = ref<Wallet | null>(null)
const movements = ref<WalletMovement[]>([])
const invoices = ref<Invoice[]>([])
const payments = ref<Payment[]>([])
const periods = ref<ServicePeriod[]>([])
const plans = ref<Plan[]>([])
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const preview = ref<RefundPreview | null>(null)
let generation = 0

const canRecord = computed(() => can('payments.record'))
const canReverse = computed(() => can('payments.reverse'))
const canRefund = computed(() => can('payments.refund'))
const canAdjust = computed(() => can('wallet.adjust'))
const canManage = computed(() => can('customers.manage'))
const activePlans = computed(() => plans.value.filter((p) => !p.retired_at && p.kind === 'pppoe'))

const payForm = reactive({ amount: '', method: 'cash', reference: '', key: newKey() })
const adjustForm = reactive({ direction: 'credit', amount: '', reason: '', key: newKey() })
const planChoice = ref('')

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e)
}

async function optional<T>(request: Promise<T>): Promise<T | null> {
  try {
    return await request
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return null
    throw e
  }
}

// Last 7 days of payments from this customer, oldest to newest, by the ISP's own days (Nairobi).
const nairobiDay = (when: Date) => new Intl.DateTimeFormat('en-CA', { timeZone: 'Africa/Nairobi' }).format(when)
const days = computed(() => {
  const out: { day: string; amount_minor: number; count: number }[] = []
  for (let i = 6; i >= 0; i--) {
    const iso = nairobiDay(new Date(Date.now() - i * 86_400_000))
    const dayPayments = payments.value.filter((p) => nairobiDay(new Date(p.received_at)) === iso)
    out.push({ day: iso, amount_minor: dayPayments.reduce((sum, p) => sum + p.amount_minor, 0), count: dayPayments.length })
  }
  return out
})
const maxDay = computed(() => Math.max(1, ...days.value.map((d) => d.amount_minor)))
const dayLabel = (iso: string) => new Date(iso + 'T12:00:00+03:00').toLocaleDateString('en-KE', { weekday: 'short', timeZone: 'Africa/Nairobi' })

async function load() {
  const current = ++generation
  loading.value = true
  error.value = ''
  preview.value = null
  try {
    const id = customerId.value
    const [cust, sub, wal, moves, bills, paid, planList, recent, promised] = await Promise.all([
      api<Customer>('GET', `/customers/${id}`),
      optional(api<Subscription>('GET', `/customers/${id}/subscription`)),
      api<Wallet>('GET', `/customers/${id}/wallet`),
      api<WalletMovement[]>('GET', `/customers/${id}/wallet/movements?limit=20`),
      api<Invoice[]>('GET', `/invoices?customer_id=${id}&limit=20`),
      api<Payment[]>('GET', `/payments?customer_id=${id}&limit=20`),
      api<Plan[]>('GET', '/plans'),
      optional(api<TextLine[]>('GET', `/customers/${id}/messages`)),
      optional(api<Promise_[]>('GET', `/customers/${id}/promises`)),
    ])
    const periodList = sub ? await api<ServicePeriod[]>('GET', `/subscriptions/${sub.id}/periods`) : []
    if (generation !== current) return
    customer.value = cust
    texts.value = recent ?? []
    promises.value = promised ?? []
    subscription.value = sub
    wallet.value = wal
    movements.value = moves
    invoices.value = bills
    payments.value = paid
    periods.value = periodList
    plans.value = planList
  } catch (e) {
    if (generation === current) error.value = message(e)
  } finally {
    if (generation === current) loading.value = false
  }
}

/** Runs one change, then reloads. Ignores the result if the ISP was switched meanwhile. */
async function run(done: string, action: () => Promise<unknown>) {
  if (busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    await action()
    if (session.me?.active_tenant?.id !== tenantId) return
    notice.value = done
    await load()
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = message(e)
  } finally {
    busy.value = false
  }
}

function needsReference(method: string) {
  return method === 'mpesa' || method === 'bank'
}

async function recordPayment() {
  const amount = parseKes(payForm.amount)
  if (amount === null || amount <= 0) { error.value = 'Enter an amount such as 1500 or 1500.50.'; return }
  if (needsReference(payForm.method) && !payForm.reference.trim()) { error.value = 'M-Pesa and bank payments need the receipt or transaction reference.'; return }
  await run('Payment recorded.', async () => {
    await api<Payment>('POST', `/customers/${customerId.value}/payments`, {
      amount_minor: amount, method: payForm.method,
      external_ref: payForm.reference.trim() || null, idempotency_key: payForm.key,
    })
    Object.assign(payForm, { amount: '', reference: '', key: newKey() })
  })
}

async function adjust() {
  const amount = parseKes(adjustForm.amount)
  if (amount === null || amount <= 0) { error.value = 'Enter an amount such as 200 or 200.50.'; return }
  if (adjustForm.reason.trim().length < 3) { error.value = 'A reason is required.'; return }
  const signed = adjustForm.direction === 'credit' ? amount : -amount
  await run('Wallet adjusted.', async () => {
    await api('POST', `/customers/${customerId.value}/wallet/adjustments`, {
      amount_minor: signed, reason: adjustForm.reason.trim(), idempotency_key: adjustForm.key,
    })
    Object.assign(adjustForm, { amount: '', reason: '', key: newKey() })
  })
}

async function subscribe() {
  if (!planChoice.value) return
  await run('Subscription created.', () =>
    api('POST', `/customers/${customerId.value}/subscription`, { plan_id: planChoice.value }))
}

async function cancelSubscription() {
  if (!subscription.value) return
  if (!window.confirm('Cancel this subscription? Renewals stop. Time already paid for stays.')) return
  const id = subscription.value.id
  await run('Subscription cancelled.', () => api('POST', `/subscriptions/${id}/cancel`))
}

async function issueInvoice() {
  if (!subscription.value) return
  const id = subscription.value.id
  await run('Invoice issued.', () => api('POST', `/subscriptions/${id}/invoices`, {}))
}

function askReason(prompt: string): string | null {
  const reason = window.prompt(prompt)?.trim() ?? ''
  if (reason.length < 3) {
    if (reason.length > 0) error.value = 'A reason of at least 3 characters is required.'
    return null
  }
  return reason
}

async function voidInvoice(invoice: Invoice) {
  const reason = askReason(`Void invoice ${invoice.invoice_number}? Give a reason.`)
  if (!reason) return
  await run('Invoice voided.', () => api('POST', `/invoices/${invoice.id}/void`, { reason }))
}

async function reversePayment(payment: Payment) {
  const reason = askReason(
    `Reverse the ${formatKes(payment.amount_minor)} payment? This undoes any service it paid for. Give a reason.`)
  if (!reason) return
  await run('Payment reversed.', () =>
    api('POST', `/payments/${payment.id}/reverse`, { reason, idempotency_key: newKey() }))
}

async function showRefund(period: ServicePeriod) {
  error.value = ''
  preview.value = null
  try {
    preview.value = await api<RefundPreview>('GET', `/periods/${period.period_id}/refund-preview`)
  } catch (e) {
    error.value = message(e)
  }
}

async function refund(period: ServicePeriod) {
  const p = preview.value
  if (!p) return
  const reason = askReason(
    `Refund ${formatKes(p.credit_minor)} (${p.days_credited} unused days) to the wallet? Give a reason.`)
  if (!reason) return
  await run('Refund credited to the wallet.', () =>
    api('POST', `/periods/${period.period_id}/refund`, { reason, idempotency_key: newKey() }))
}

const kindLabels: Record<string, string> = {
  payment: 'Payment', invoice_settlement: 'Invoice paid', adjustment: 'Adjustment',
  reversal: 'Reversal', refund: 'Refund',
}
const label = (kind: string) => kindLabels[kind] ?? kind
const planName = computed(() => plans.value.find((p) => p.id === subscription.value?.plan_id)?.name ?? 'Plan')

onMounted(load)
watch(customerId, () => { notice.value = ''; void load() })
watch(() => session.me?.active_tenant?.id, () => { notice.value = ''; void load() })
onUnmounted(() => { generation++ })
</script>

<template>
  <div class="stack">
    <div v-if="!embedded" class="page-header">
      <div>
        <h1>{{ customer?.name ?? 'Customer' }} billing</h1>
        <p class="description">Account <span class="mono">{{ customer?.account_number ?? '' }}</span>. Money is in the wallet; invoices are paid from it automatically.</p>
      </div>
      <div class="actions">
        <RouterLink v-if="can('tickets.read')" class="btn btn-outline" :to="{ path: '/tickets', query: { customer_id: customerId } }">Tickets</RouterLink>
        <RouterLink v-if="customer && customer.status !== 'closed' && can('tickets.manage')" class="btn" :to="{ path: '/tickets', query: { customer_id: customerId, create: '1' } }">New ticket</RouterLink>
        <RouterLink class="btn btn-outline" to="/customers">Back to customers</RouterLink>
      </div>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="loading && !customer" class="empty">Loading…</p>

    <template v-if="customer">
      <TabBar :tabs="tabs" :model-value="tab" label="Customer billing sections" @update:model-value="(k) => (tab = k)" />
      <div v-show="tab === 'overview'" class="card">
        <div class="card-header">
          <h2>Wallet</h2>
          <p class="description">Balance {{ formatKes(wallet?.balance_minor ?? 0) }}</p>
        </div>
        <div v-if="canRecord" class="card-content">
          <form class="form-grid" @submit.prevent="recordPayment">
            <div class="field"><label for="p-amount">Record payment (KES)</label><input id="p-amount" v-model="payForm.amount" class="input" inputmode="decimal" placeholder="1500" /></div>
            <div class="field">
              <label for="p-method">Method</label>
              <select id="p-method" v-model="payForm.method" class="input">
                <option value="cash">Cash</option><option value="mpesa">M-Pesa</option>
                <option value="bank">Bank</option><option value="other">Other</option>
              </select>
            </div>
            <div class="field"><label for="p-ref">Receipt or reference{{ needsReference(payForm.method) ? '' : ' (optional)' }}</label><input id="p-ref" v-model="payForm.reference" class="input" maxlength="64" /></div>
            <button class="btn" type="submit" :disabled="busy">Record payment</button>
          </form>
        </div>
        <div v-if="canAdjust" class="card-content">
          <form class="form-grid" @submit.prevent="adjust">
            <div class="field">
              <label for="a-dir">Adjust wallet</label>
              <select id="a-dir" v-model="adjustForm.direction" class="input"><option value="credit">Credit</option><option value="debit">Debit</option></select>
            </div>
            <div class="field"><label for="a-amount">Amount (KES)</label><input id="a-amount" v-model="adjustForm.amount" class="input" inputmode="decimal" /></div>
            <div class="field"><label for="a-reason">Reason</label><input id="a-reason" v-model="adjustForm.reason" class="input" maxlength="200" /></div>
            <button class="btn btn-outline" type="submit" :disabled="busy">Adjust</button>
          </form>
        </div>
      </div>

      <div v-if="payments.length" v-show="tab === 'overview'" class="card">
        <div class="card-header"><h2>Payments, last 7 days</h2><p class="description">Money received from this customer</p></div>
        <div class="card-content">
          <ul class="bars" role="list" aria-label="Payments received per day">
            <li v-for="d in days" :key="d.day" :title="dayLabel(d.day) + ': ' + formatKes(d.amount_minor) + ' from ' + d.count + ' payment' + (d.count === 1 ? '' : 's')">
              <span class="bar-value">{{ d.amount_minor ? formatKes(d.amount_minor).replace('KES ', '') : '' }}</span>
              <span class="bar" :style="{ height: Math.max(d.amount_minor ? 4 : 2, Math.round((d.amount_minor / maxDay) * 100)) + 'px' }" :class="{ empty: !d.amount_minor }" />
              <span class="bar-label">{{ dayLabel(d.day) }}</span>
            </li>
          </ul>
        </div>
      </div>

      <div v-show="tab === 'overview'" class="card">
        <div class="card-header">
          <h2>Subscription</h2>
          <p v-if="subscription" class="description">{{ planName }} · {{ subscription.status }}</p>
          <p v-else class="description">This customer has no subscription yet.</p>
        </div>
        <div v-if="canManage" class="card-content actions">
          <template v-if="!subscription || subscription.status !== 'active'">
            <select v-model="planChoice" class="input" aria-label="Plan">
              <option value="">Choose a plan</option>
              <option v-for="p in activePlans" :key="p.id" :value="p.id">{{ p.name }} · {{ formatKes(p.price_minor) }}</option>
            </select>
            <button class="btn" type="button" :disabled="busy || !planChoice" @click="subscribe">Subscribe</button>
          </template>
          <button v-else class="btn btn-outline" type="button" :disabled="busy" @click="cancelSubscription">Cancel subscription</button>
        </div>
      </div>

      <div v-show="tab === 'billing'" class="card card-flush">
        <div class="card-header">
          <h2>Invoices</h2>
          <div v-if="canRecord && subscription?.status === 'active'" class="action"><button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="issueInvoice">Issue invoice now</button></div>
        </div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Number</th><th>Plan</th><th>Amount</th><th>Issued</th><th>Status</th><th v-if="canReverse">Actions</th></tr></thead>
            <tbody>
              <tr v-for="i in invoices" :key="i.id">
                <td class="mono">{{ i.invoice_number }}</td>
                <td>{{ i.plan_name }}</td>
                <td>{{ formatKes(i.gross_minor) }}<div v-if="i.tax_minor" class="cell-secondary">incl. {{ i.tax_name }} {{ formatKes(i.tax_minor) }}</div></td>
                <td>{{ formatTime(i.issued_at) }}</td>
                <td><span class="badge badge-outline">{{ i.voided_at ? 'Void' : i.settled ? 'Paid' : 'Unpaid' }}</span></td>
                <td v-if="canReverse"><button v-if="!i.voided_at && !i.settled" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="voidInvoice(i)">Void</button></td>
              </tr>
            </tbody>
          </table>
          <p v-if="!invoices.length" class="empty">No invoices yet.</p>
        </div>
      </div>

      <div v-show="tab === 'followup'" class="card card-flush">
        <div class="card-header">
          <h2>Pay later</h2>
          <p class="description">A promise to pay by a date holds off automatic suspension until then. It does not change speed or invoices.</p>
        </div>
        <div v-if="canManage && !standing" class="card-content actions">
          <button class="btn" type="button" :disabled="busy" @click="openPromise">Record a promise</button>
        </div>
        <div class="table-wrap">
          <table v-if="promises.length">
            <thead><tr><th>Pays by</th><th>Note</th><th>Status</th><th v-if="canManage"></th></tr></thead>
            <tbody>
              <tr v-for="p in promises" :key="p.id">
                <td>{{ p.promised_on }}</td>
                <td>{{ p.note || '—' }}</td>
                <td><span class="badge" :class="p.state === 'standing' ? 'badge-success' : p.state === 'lapsed' ? 'badge-warning' : 'badge-outline'">{{ promiseState[p.state] }}</span></td>
                <td v-if="canManage"><button v-if="p.state === 'standing'" class="btn btn-outline" type="button" :disabled="busy" @click="cancelPromise(p)">Cancel</button></td>
              </tr>
            </tbody>
          </table>
          <p v-else class="empty">No promises recorded for this customer.</p>
        </div>
      </div>

      <div v-show="tab === 'followup'" class="card card-flush">
        <div class="card-header"><h2>Recent texts</h2><p class="description">The last three messages sent to this number.</p></div>
        <div class="table-wrap">
          <table v-if="texts.length">
            <thead><tr><th>Sent</th><th>Message</th><th>Result</th></tr></thead>
            <tbody>
              <tr v-for="t in texts" :key="t.id">
                <td>{{ formatTime(t.created_at) }}</td>
                <td>{{ textKind[t.kind] ?? t.kind }}</td>
                <td><span class="badge" :class="t.state === 'sent' ? 'badge-success' : t.state === 'failed' ? 'badge-destructive' : 'badge-outline'">{{ textState[t.state] ?? t.state }}</span></td>
              </tr>
            </tbody>
          </table>
          <p v-else class="empty">No texts sent to this customer yet.</p>
        </div>
      </div>

      <div v-show="tab === 'billing'" class="card card-flush">
        <div class="card-header"><h2>Service periods</h2></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>From</th><th>To</th><th>Grace</th><th v-if="canRefund">Actions</th></tr></thead>
            <tbody>
              <tr v-for="(p, index) in periods" :key="p.period_id">
                <td>{{ formatTime(p.starts_at) }}</td>
                <td>{{ formatTime(p.ends_at) }}</td>
                <td>{{ p.grace_days }} days</td>
                <td v-if="canRefund">
                  <div v-if="index === 0" class="actions">
                    <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="showRefund(p)">Refund unused days</button>
                    <template v-if="preview && preview.period_id === p.period_id">
                      <span class="cell-secondary">{{ preview.days_credited }} days = {{ formatKes(preview.credit_minor) }}</span>
                      <button class="btn btn-sm" type="button" :disabled="busy || preview.credit_minor <= 0" @click="refund(p)">Refund to wallet</button>
                    </template>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
          <p v-if="!periods.length" class="empty">No paid service yet.</p>
        </div>
      </div>

      <div v-show="tab === 'payments'" class="card card-flush">
        <div class="card-header"><h2>Payments</h2></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Received</th><th>Amount</th><th>Method</th><th>Reference</th><th v-if="canReverse">Actions</th></tr></thead>
            <tbody>
              <tr v-for="p in payments" :key="p.id">
                <td>{{ formatTime(p.received_at) }}</td>
                <td>{{ formatKes(p.amount_minor) }}</td>
                <td>{{ p.method }}</td>
                <td class="mono">{{ p.external_ref ?? '—' }}</td>
                <td v-if="canReverse"><button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="reversePayment(p)">Reverse</button></td>
              </tr>
            </tbody>
          </table>
          <p v-if="!payments.length" class="empty">No payments yet.</p>
        </div>
      </div>

      <div v-show="tab === 'payments'" class="card card-flush">
        <div class="card-header"><h2>Wallet history</h2></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>When</th><th>What</th><th>Amount</th><th>Balance</th></tr></thead>
            <tbody>
              <tr v-for="m in movements" :key="m.id">
                <td>{{ formatTime(m.created_at) }}</td>
                <td>{{ label(m.kind) }}</td>
                <td>{{ formatKes(m.amount_minor) }}</td>
                <td>{{ formatKes(m.balance_after_minor) }}</td>
              </tr>
            </tbody>
          </table>
          <p v-if="!movements.length" class="empty">No wallet activity yet.</p>
        </div>
      </div>
    </template>
      <AppDialog v-if="promising" title="Record a promise to pay" :busy="busy" @close="promising = false">
      <form class="dialog-form" aria-label="New promise" @submit.prevent="savePromise">
        <div class="field">
          <label for="promise-date">Pays by</label>
          <input id="promise-date" v-model="promiseForm.promised_on" class="input" type="date" required :min="nairobiToday()" :max="nairobiLimit()" />
        </div>
        <div class="field">
          <label for="promise-note">Note (optional)</label>
          <input id="promise-note" v-model="promiseForm.note" class="input" maxlength="200" />
        </div>
        <p class="hint span-2">Up to 14 days ahead. Until that date this customer will not be suspended for non-payment.</p>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="promising = false">Cancel</button>
          <button class="btn" type="submit" :disabled="busy || !promiseForm.promised_on">Record promise</button>
        </div>
      </form>
    </AppDialog>
</div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 10px; }
.bars { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); gap: 8px; align-items: end; height: 120px; }
.bars li { display: flex; flex-direction: column; align-items: center; justify-content: flex-end; gap: 4px; height: 100%; min-width: 0; }
.bar { width: 100%; max-width: 36px; background: var(--primary); border-radius: var(--radius-sm) var(--radius-sm) 0 0; }
.bar.empty { background: var(--border); }
.bar-value { font-size: 11px; color: var(--muted-foreground); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 100%; }
.bar-label { font-size: 12px; color: var(--muted-foreground); }
</style>
