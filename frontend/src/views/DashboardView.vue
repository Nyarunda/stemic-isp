<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, formatKes, formatTime, type AuditRow, type DashboardSummary, type Member } from '../api'
import { can, canPlatform, session } from '../session'

// A ticket from the attention list opens in a window.
const ticketView = ref('')
import TicketDialog from '../components/TicketDialog.vue'
import PlatformOverviewView from './PlatformOverviewView.vue'

interface Org { id: string; slug: string; display_name: string; status: string; created_at: string; members: number }

const org = ref<Org | null>(null)
const members = ref<Member[]>([])
const audit = ref<AuditRow[]>([])
const error = ref('')
const summary = ref<DashboardSummary>({})
// Monthly bills that are due or due soon (a reminder only says "usually due on day N"; it moves no money).
type Bill = { id: string; label: string; supplier: string; amount_minor: number | null; day_of_month: number; active: boolean; status: 'paid' | 'due' | 'soon' | 'later' }
const bills = ref<Bill[]>([])
// Things a person has to look at. Practice (sandbox) items are labelled so they are never mistaken for money.
type Need = { key: string; text: string; to: string; tone: 'warn' | 'info' }
const needs = computed<Need[]>(() => {
  const m = summary.value.mpesa
  if (!m) return []
  const list: Need[] = []
  const many = (n: number, one: string, more: string) => `${n} ${n === 1 ? one : more}`
  if (m.unmatched_live) list.push({ key: 'ul', tone: 'warn', to: '/mpesa', text: `${many(m.unmatched_live, 'M-Pesa payment', 'M-Pesa payments')} received but not matched to a customer` })
  if (m.awaiting_live) list.push({ key: 'al', tone: 'warn', to: '/mpesa', text: `${many(m.awaiting_live, 'M-Pesa payment', 'M-Pesa payments')} waiting for Safaricom to confirm` })
  if (m.unmatched_test) list.push({ key: 'ut', tone: 'info', to: '/mpesa', text: `${many(m.unmatched_test, 'practice payment', 'practice payments')} not matched (sandbox, no real money)` })
  if (m.awaiting_test) list.push({ key: 'at', tone: 'info', to: '/mpesa', text: `${many(m.awaiting_test, 'practice payment', 'practice payments')} waiting to be confirmed (sandbox)` })
  if (m.failed_prompts_7_days) list.push({ key: 'fp', tone: 'info', to: '/mpesa?tab=stk', text: `${many(m.failed_prompts_7_days, 'payment prompt', 'payment prompts')} failed or timed out in the last 7 days` })
  return list
})
// Plain words for the activity list; anything not listed is shown as it is recorded.
const actionWords: Record<string, string> = {
  'mpesa.alert': 'M-Pesa alert sent',
  'mpesa.stk.created': 'Payment prompt sent to a customer',
  'mpesa.stk.failed': 'Payment prompt failed',
  'mpesa.callback.received': 'Safaricom sent a payment notice',
  'mpesa.callback.rejected': 'A payment notice was refused',
  'mpesa.callback.registered': 'Payment notice address registered with Safaricom',
  'mpesa.callback.token_rotated': 'Payment notice address replaced',
  'mpesa.credentials.put': 'M-Pesa credentials saved',
  'mpesa.initiator.put': 'M-Pesa initiator login saved',
  'mpesa.certificate.put': 'Safaricom certificate saved',
}
const actionText = (action: string) => actionWords[action] ?? action
const billsDue = computed(() => bills.value.filter((b) => b.active && (b.status === 'due' || b.status === 'soon')))

// One dashboard address: platform staff with no ISP chosen see the platform summary here.
const platformMode = computed(() => !session.me?.active_tenant && canPlatform('platform.tenants.read'))

const maxDay = computed(() => Math.max(1, ...(summary.value.payments?.days.map((d) => d.amount_minor) ?? [0])))
const dayLabel = (iso: string) => new Date(iso + 'T00:00:00').toLocaleDateString('en-KE', { weekday: 'short' })
const mfaShare = computed(() => {
  if (members.value.length === 0) return '—'
  const on = members.value.filter((m) => m.mfa_enabled).length
  return `${on} / ${members.value.length}`
})

onMounted(async () => {
  try {
    if (!session.me?.active_tenant) return
    const [orgData, summaryData] = await Promise.all([api<Org>('GET', '/org'), api<DashboardSummary>('GET', '/dashboard/summary')])
    org.value = orgData
    summary.value = summaryData
    if (can('users.read')) members.value = await api<Member[]>('GET', '/users')
    if (can('audit.read')) audit.value = await api<AuditRow[]>('GET', '/audit?limit=8')
    if (can('journal.read')) bills.value = await api<Bill[]>('GET', '/expenses/reminders').catch(() => [])
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
})
</script>

<template>
  <PlatformOverviewView v-if="platformMode" />
  <div v-else class="page">
    <div class="page-head">
      <div>
        <h1>{{ org?.display_name ?? 'Dashboard' }}</h1>
        <p v-if="org" class="muted mono">{{ org.slug }}</p>
      </div>
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>
    <p v-if="!session.me?.active_tenant" class="notice">Choose an ISP, or open ISP organisations to manage the platform.</p>

    <div v-if="org" class="grid-4">
      <div class="card kpi">
        <div class="card-header"><span class="description">Active staff</span></div>
        <div class="card-content kpi-value">{{ org.members }}</div>
      </div>
      <div class="card kpi">
        <div class="card-header"><span class="description">Two-step sign-in</span></div>
        <div class="card-content kpi-value">{{ mfaShare }}</div>
      </div>
      <div class="card kpi">
        <div class="card-header"><span class="description">Your role</span></div>
        <div class="card-content kpi-value role">{{ session.me?.active_tenant?.role }}</div>
      </div>
      <div class="card kpi">
        <div class="card-header"><span class="description">Status</span></div>
        <div class="card-content">
          <span class="badge" :class="org.status === 'active' ? 'badge-success' : 'badge-warning'">{{ org.status }}</span>
        </div>
      </div>
    </div>

    <div v-if="org && (summary.customers || summary.tickets || summary.payments || summary.routers)" class="grid-4">
      <RouterLink v-if="summary.customers" to="/customers" class="card kpi link" aria-label="Customers">
        <div class="card-header"><span class="description">Customers</span></div>
        <div class="card-content kpi-value">{{ summary.customers.active.toLocaleString() }}<span class="unit"> active</span></div>
        <div class="card-content muted small">{{ summary.customers.total.toLocaleString() }} total · {{ summary.customers.suspended }} suspended · {{ summary.customers.new_7_days }} new this week · {{ summary.customers.new_this_month }} new this month</div>
      </RouterLink>
      <RouterLink v-if="summary.tickets" to="/tickets" class="card kpi link" aria-label="Support tickets">
        <div class="card-header"><span class="description">Open tickets</span></div>
        <div class="card-content kpi-value">{{ (summary.tickets.open + summary.tickets.in_progress).toLocaleString() }}</div>
        <div class="card-content muted small">{{ summary.tickets.late }} late · {{ summary.tickets.unassigned }} unassigned · {{ summary.tickets.high_priority }} high priority · {{ summary.tickets.pending_customer }} waiting on customer</div>
      </RouterLink>
      <RouterLink v-if="summary.payments" to="/mpesa" class="card kpi link" aria-label="Payments">
        <div class="card-header"><span class="description">Payments today</span></div>
        <div class="card-content kpi-value money">{{ formatKes(summary.payments.today_minor) }}</div>
        <div class="card-content muted small">{{ formatKes(summary.payments.total_minor) }} in the last 7 days</div>
      </RouterLink>
      <RouterLink v-if="summary.payments" to="/mpesa" class="card kpi link" aria-label="Payments this month">
        <div class="card-header"><span class="description">This month</span></div>
        <div class="card-content kpi-value money">{{ formatKes(summary.payments.month_minor) }}</div>
        <div class="card-content muted small">Received since the 1st<template v-if="summary.payments.expenses_month_minor !== null"> · {{ formatKes(summary.payments.expenses_month_minor) }} spent · {{ formatKes(summary.payments.month_minor - summary.payments.expenses_month_minor) }} left</template></div>
      </RouterLink>
      <RouterLink v-if="summary.customers" to="/customers?status=no_pass" class="card kpi link" aria-label="Customers with no active pass">
        <div class="card-header"><span class="description">No active pass</span></div>
        <div class="card-content kpi-value">{{ summary.customers.no_pass.toLocaleString() }}</div>
        <div class="card-content muted small">Active customers whose paid period has ended</div>
      </RouterLink>
      <RouterLink v-if="summary.customers" to="/reports/renewals" class="card kpi link" aria-label="Renewals due in the next 5 days">
        <div class="card-header"><span class="description">Renewals due</span></div>
        <div class="card-content kpi-value">{{ summary.customers.renewals_due_5_days.toLocaleString() }}</div>
        <div class="card-content muted small">Paid period ends in the next 5 days</div>
      </RouterLink>
      <RouterLink v-if="summary.payments" to="/reports/billing" class="card kpi link" aria-label="Unpaid invoices">
        <div class="card-header"><span class="description">Unpaid invoices</span></div>
        <div class="card-content kpi-value">{{ summary.payments.unpaid_invoices.toLocaleString() }}</div>
        <div class="card-content muted small">{{ formatKes(summary.payments.unpaid_minor) }} waiting to be paid</div>
      </RouterLink>
      <RouterLink v-if="summary.routers" to="/routers" class="card kpi link" aria-label="Routers">
        <div class="card-header"><span class="description">Routers</span></div>
        <div class="card-content kpi-value">{{ summary.routers.active }}</div>
        <div class="card-content muted small">{{ summary.routers.retired }} retired<template v-if="summary.routers.with_incidents"> · {{ summary.routers.with_incidents }} with incidents</template></div>
      </RouterLink>
    </div>

    <div v-if="summary.payments || summary.tickets || needs.length" class="split">
      <div v-if="summary.payments" class="card">
        <div class="card-header"><h2>Payments, last 7 days</h2><p class="description">Money received per day (Nairobi time)</p></div>
        <div class="card-content">
          <ul class="bars" role="list" aria-label="Payments received per day">
            <li v-for="d in summary.payments.days" :key="d.day" :title="dayLabel(d.day) + ': ' + formatKes(d.amount_minor) + ' from ' + d.count + ' payment' + (d.count === 1 ? '' : 's')">
              <span class="bar-value">{{ d.amount_minor ? formatKes(d.amount_minor).replace('KES ', '') : '' }}</span>
              <span class="bar" :style="{ height: Math.max(d.amount_minor ? 4 : 2, Math.round((d.amount_minor / maxDay) * 100)) + 'px' }" :class="{ empty: !d.amount_minor }" />
              <span class="bar-label">{{ dayLabel(d.day) }}</span>
            </li>
          </ul>
        </div>
      </div>
      <div v-if="billsDue.length" class="card">
        <div class="card-header"><h2>Bills to pay</h2><p class="description">Monthly bills that are due or due soon</p></div>
        <div class="card-content">
          <ul class="attention" role="list">
            <li v-for="b in billsDue" :key="b.id">
              <span><strong>{{ b.label }}</strong>{{ b.supplier ? ' · ' + b.supplier : '' }}<span v-if="b.amount_minor !== null" class="muted"> · {{ formatKes(b.amount_minor) }}</span></span>
              <span class="badge" :class="b.status === 'due' ? 'badge-destructive' : 'badge-warning'">{{ b.status === 'due' ? 'Due' : 'Due soon' }} · day {{ b.day_of_month }}</span>
            </li>
          </ul>
          <RouterLink to="/expenses" class="muted">Open expenses</RouterLink>
        </div>
      </div>
      <div v-if="needs.length" class="card">
        <div class="card-header"><h2>Payments that need a person</h2><p class="description">Open the M-Pesa page to deal with them</p></div>
        <div class="card-content">
          <ul class="attention" role="list">
            <li v-for="n in needs" :key="n.key">
              <RouterLink :to="n.to">{{ n.text }}</RouterLink>
              <span class="badge" :class="n.tone === 'warn' ? 'badge-destructive' : 'badge-warning'">{{ n.tone === 'warn' ? 'Real money' : 'Practice' }}</span>
            </li>
          </ul>
        </div>
      </div>
      <div v-if="summary.tickets" class="card">
        <div class="card-header"><h2>Needs attention</h2><p class="description">Late first, then the most urgent open tickets</p></div>
        <div class="card-content">
          <p v-if="summary.tickets.attention.length === 0" class="muted">Nothing is waiting.</p>
          <ul v-else class="attention" role="list">
            <li v-for="t in summary.tickets.attention" :key="t.id">
              <a href="#" class="ticket-link" @click.prevent="ticketView = t.id"><strong>#{{ t.number }}</strong> {{ t.subject }}</a>
              <span class="badges"><span v-if="t.sla_state === 'breached'" class="badge badge-destructive">Late</span><span class="badge" :class="t.priority === 'urgent' ? 'badge-destructive' : t.priority === 'high' ? 'badge-warning' : 'badge-outline'">{{ t.priority }}</span></span>
            </li>
          </ul>
        </div>
      </div>
    </div>

    <div v-if="audit.length" class="card card-flush">
      <div class="card-header">
        <h2>Recent activity</h2>
        <p class="description">Latest audit records for this ISP</p>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>When</th><th>Who</th><th>Action</th><th>Result</th></tr></thead>
          <tbody>
            <tr v-for="row in audit" :key="row.id">
              <td class="muted">{{ formatTime(row.occurred_at) }}</td>
              <td>{{ row.actor_email ?? (row.acting_as_platform ? 'Stemic support' : '—') }}</td>
              <td :title="row.action">{{ actionText(row.action) }}</td>
              <td>
                <span class="badge" :class="row.outcome === 'success' ? 'badge-success' : row.outcome === 'denied' ? 'badge-warning' : 'badge-destructive'">
                  {{ row.outcome }}
                </span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
    <TicketDialog v-if="ticketView" :ticket-id="ticketView" @close="ticketView = ''" />
  </div>
</template>

<style scoped>
.role { font-size: 22px; line-height: 30px; text-transform: capitalize; }
.link { text-decoration: none; color: inherit; transition: box-shadow .15s var(--ease), transform .15s var(--ease); }
.link:hover { box-shadow: 0 0 0 1px var(--ring), var(--shadow-md); }
.link:focus-visible { outline: 2px solid var(--ring); outline-offset: 2px; }
.unit { font-size: 13px; font-weight: 400; color: var(--muted-foreground); }
.money { font-size: 20px; }
.small { font-size: 12px; line-height: 16px; }
.split { display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); gap: 12px; }
.bars { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); gap: 8px; align-items: end; height: 150px; }
.bars li { display: flex; flex-direction: column; align-items: center; justify-content: flex-end; gap: 4px; height: 100%; min-width: 0; }
.bar { width: 100%; max-width: 44px; background: var(--primary); border-radius: var(--radius-sm) var(--radius-sm) 0 0; }
.bar.empty { background: var(--border); }
.bar-value { font-size: 11px; color: var(--muted-foreground); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 100%; }
.bar-label { font-size: 12px; color: var(--muted-foreground); }
.attention { list-style: none; margin: 0; padding: 0; display: grid; gap: 6px; }
.badges { display: flex; gap: 4px; flex-shrink: 0; }
.attention li { display: flex; justify-content: space-between; gap: 8px; align-items: center; }
.ticket-link { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; text-decoration: none; }
.ticket-link:hover { text-decoration: underline; }
@media (max-width: 800px) { .split { grid-template-columns: minmax(0, 1fr); } }
</style>
