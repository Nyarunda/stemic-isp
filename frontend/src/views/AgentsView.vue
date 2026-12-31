<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import { computed, onMounted, reactive, ref } from 'vue'
import { ApiError, api, formatDuration, formatKes, formatTime, newKey, parseKes, type Plan } from '../api'
import { can, session } from '../session'

interface Agent { id: string; name: string; phone: string; commission_bp: number; status: string; float_minor: number }
interface Batch {
  id: string; agent_id: string; plan_name: string; duration_minutes: number; face_minor: number
  commission_bp: number; quantity: number; expires_at: string; issued: number; redeemed: number; expired: number; voided: number
}
interface Void {
  id: string; batch_id: string; mode: string; requested_count: number | null; listed: number; on_conflict: string
  reason_code: string; reason_note: string; decision_note: string; state: string; requested_by: string
  decided_by: string | null; self_approved: boolean; voided_count: number | null; skipped_count: number | null
  refund_minor: number | null; created_at: string; decided_at: string | null
}
interface Issued { batch: Batch; codes: string[] }
interface BatchVoucher { id: string; last4: string; state: string; redeemed_at: string | null }

const agents = ref<Agent[]>([])
const plans = ref<Plan[]>([])
const batches = ref<Batch[]>([])
const current = ref<Agent | null>(null)
const issued = ref<Issued | null>(null)
const viewBatch = ref<Batch | null>(null)
const batchVouchers = ref<BatchVoucher[]>([])
const voids = ref<Void[]>([])
const voidBatch = ref<Batch | null>(null)
// Which form window is open: add agent, top up the float, or make a voucher batch.
const dialog = ref<'agent' | 'topup' | 'batch' | 'statement' | null>(null)
type StatementLine = { id: string; kind: 'topup' | 'batch' | 'commission' | 'void_refund'; amount_minor: number; balance_minor: number; created_at: string }
type Statement = { name: string; float_minor: number; topups_minor: number; batches_minor: number; commission_minor: number; refunds_minor: number; lines: StatementLine[] }
const statement = ref<Statement | null>(null)
const kindLabel: Record<StatementLine['kind'], string> = { topup: 'Top-up', batch: 'Voucher batch', commission: 'Commission', void_refund: 'Void refund' }
async function openStatement() {
  if (!current.value) return
  error.value = ''
  statement.value = null
  dialog.value = 'statement'
  try {
    statement.value = await api<Statement>('GET', `/agents/${current.value.id}/statement`)
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}
function openDialog(which: 'agent' | 'topup' | 'batch') { error.value = ''; notice.value = ''; dialog.value = which }
function closeDialogs() { if (busy.value) return; dialog.value = null; voidBatch.value = null; issued.value = null; error.value = '' }
const busy = ref(false)
const error = ref('')
const notice = ref('')
const canManage = computed(() => can('vouchers.manage'))
const canVoid = computed(() => can('vouchers.void'))
const canApprove = computed(() => can('vouchers.void_approve'))
const me = computed(() => session.me?.user_id ?? '')
const reasons: Record<string, string> = {
  wrong_agent: 'Wrong agent', wrong_plan: 'Wrong plan', lost_or_stolen: 'Lost or stolen',
  printing_fault: 'Printing fault', dispute: 'Dispute', agent_ended: 'Agent ended', other: 'Other',
}
const voidForm = reactive({ mode: 'all', count: 1, codes: '', reason_code: 'printing_fault', reason_note: '' })
let voidKey = newKey()
const hotspotPlans = computed(() => plans.value.filter((p) => p.kind === 'hotspot' && !p.retired_at))
const agentForm = reactive({ name: '', phone: '', commission_percent: '10' })
const topForm = reactive({ amount: '', method: 'cash', reference: '' })
const batchForm = reactive({ plan_id: '', quantity: 50, expires_in_days: 365 })
let topKey = newKey()
let batchKey = newKey()

function message(e: unknown): string {
  return e instanceof ApiError || e instanceof Error ? e.message : String(e)
}

async function load() {
  error.value = ''
  try {
    agents.value = await api<Agent[]>('GET', '/agents')
    if (can('plans.read')) plans.value = await api<Plan[]>('GET', '/plans')
    if (!batchForm.plan_id && hotspotPlans.value.length) batchForm.plan_id = hotspotPlans.value[0]!.id
    if (current.value) await open(agents.value.find((a) => a.id === current.value!.id) ?? null)
  } catch (e) {
    error.value = message(e)
  }
}

async function open(agent: Agent | null) {
  current.value = agent
  issued.value = null
  voidBatch.value = null
  batches.value = agent ? await api<Batch[]>('GET', `/agents/${agent.id}/batches`) : []
  voids.value = agent ? await api<Void[]>('GET', `/agents/${agent.id}/voids`) : []
}

function startVoid(batch: Batch) {
  voidBatch.value = batch
  voidForm.mode = 'all'
  voidForm.count = 1
  voidForm.codes = ''
  voidForm.reason_code = 'printing_fault'
  voidForm.reason_note = ''
  voidKey = newKey()
  error.value = ''
}

async function requestVoid() {
  if (!current.value || !voidBatch.value) return
  const body: Record<string, unknown> = {
    mode: voidForm.mode, reason_code: voidForm.reason_code, reason_note: voidForm.reason_note,
    idempotency_key: voidKey,
  }
  if (voidForm.mode === 'count') body.count = voidForm.count
  if (voidForm.mode === 'codes') {
    body.codes = voidForm.codes.split(/[\s,;]+/).map((c) => c.trim()).filter(Boolean)
  }
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/agents/${current.value.id}/batches/${voidBatch.value.id}/voids`, body)
    voidKey = newKey()
    voidBatch.value = null
    notice.value = 'Void requested. A second person must approve it before any money moves.'
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

async function decide(item: Void, action: 'approve' | 'reject' | 'cancel') {
  busy.value = true
  error.value = ''
  try {
    const result = await api<Void>('POST', `/voids/${item.id}/${action}`, {})
    notice.value = action === 'approve'
      ? `Void done: ${result.voided_count} voucher(s) voided, ${formatKes(result.refund_minor ?? 0)} returned to the agent's float.`
      : `Request ${result.state}.`
    await load()
  } catch (e) {
    // Reload first: load() clears the error line.
    await load()
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

function describe(item: Void): string {
  const what = item.mode === 'all' ? 'All unused vouchers'
    : item.mode === 'count' ? `${item.requested_count} unused voucher(s)` : `${item.listed} chosen code(s)`
  return `${what}, ${reasons[item.reason_code] ?? item.reason_code}`
}

async function createAgent() {
  const bp = Math.round(Number(agentForm.commission_percent) * 100)
  if (!agentForm.name.trim() || !Number.isFinite(bp) || bp < 0 || bp > 5000) {
    error.value = 'Enter a name and a commission between 0 and 50 percent.'
    return
  }
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/agents', { name: agentForm.name, phone: agentForm.phone, commission_bp: bp })
    agentForm.name = ''
    agentForm.phone = ''
    dialog.value = null
    notice.value = 'Agent added.'
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

async function topUp() {
  const amount = parseKes(topForm.amount)
  if (!current.value || !amount) { error.value = 'Enter an amount like 5000 or 5000.50.'; return }
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/agents/${current.value.id}/float`, {
      amount_minor: amount, method: topForm.method, reference: topForm.reference, idempotency_key: topKey,
    })
    topKey = newKey()
    topForm.amount = ''
    topForm.reference = ''
    dialog.value = null
    notice.value = 'Float topped up.'
    await load()
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

async function createBatch() {
  if (!current.value || !batchForm.plan_id) { error.value = 'Choose a hotspot plan.'; return }
  busy.value = true
  error.value = ''
  try {
    const result = await api<Issued>('POST', `/agents/${current.value.id}/batches`, {
      plan_id: batchForm.plan_id, quantity: batchForm.quantity,
      expires_in_days: batchForm.expires_in_days, idempotency_key: batchKey,
    })
    batchKey = newKey()
    dialog.value = null
    notice.value = ''
    // Reloading the agent clears the codes panel, so show the codes after it.
    await load()
    issued.value = result
  } catch (e) {
    error.value = message(e)
  } finally {
    busy.value = false
  }
}

async function openVouchers(batch: Batch) {
  if (!current.value) return
  try {
    batchVouchers.value = await api<BatchVoucher[]>('GET', `/agents/${current.value.id}/batches/${batch.id}/vouchers`)
    viewBatch.value = batch
  } catch (e) {
    error.value = message(e)
  }
}

function esc(text: string) {
  return text.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!)
}

// Prints one card per code from a clean window. The codes only ever exist in this page.
function printCards() {
  if (!issued.value) return
  const b = issued.value.batch
  const isp = esc(session.me?.active_tenant?.name ?? '')
  const cards = issued.value.codes.map((c) => `<div class="card"><div class="isp">${isp}</div>
    <div class="pass">${esc(b.plan_name)} · ${esc(formatDuration(b.duration_minutes))}</div>
    <div class="code">${esc(c)}</div><div class="exp">Use before ${esc(formatTime(b.expires_at))}</div></div>`).join('')
  const win = window.open('', '_blank')
  if (!win) { error.value = 'Allow pop-ups to print the cards.'; return }
  win.document.write(`<!doctype html><title>Voucher cards</title><style>
    body{margin:12px;font-family:system-ui,sans-serif}
    .grid{display:grid;grid-template-columns:repeat(3,1fr);gap:8px}
    .card{border:1px dashed #555;padding:10px;text-align:center;break-inside:avoid}
    .isp{font-weight:700;font-size:13px}.pass{font-size:12px;margin:4px 0}
    .code{font:700 18px ui-monospace,monospace;letter-spacing:1px;margin:6px 0}.exp{font-size:10px;color:#444}
    </style><div class="grid">${cards}</div><script>window.onload=function(){window.print()}<\/script>`)
  win.document.close()
}

function download() {
  if (!issued.value) return
  const rows = ['code,plan,minutes,expires', ...issued.value.codes.map((c) =>
    `${c},"${issued.value!.batch.plan_name.replace(/"/g, '""')}",${issued.value!.batch.duration_minutes},${issued.value!.batch.expires_at}`)]
  const url = URL.createObjectURL(new Blob([rows.join('\n') + '\n'], { type: 'text/csv' }))
  const link = document.createElement('a')
  link.href = url
  link.download = `vouchers-${issued.value.batch.id.slice(0, 8)}.csv`
  link.click()
  URL.revokeObjectURL(url)
}

onMounted(load)
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Agents and vouchers</h1>
        <p class="description">Agents buy voucher batches from a prepaid float and sell them on. A voucher works once. Nothing here changes a router.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" :disabled="busy" @click="openDialog('agent')">New agent</button>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error && !dialog && !voidBatch" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="dialog === 'agent'" title="New agent" :busy="busy" @close="closeDialogs">
    <form class="dialog-form" aria-label="New agent" @submit.prevent="createAgent">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="agent-name">Name</label><input id="agent-name" v-model="agentForm.name" class="input" maxlength="80" required /></div>
        <div class="field"><label for="agent-phone">Phone</label><input id="agent-phone" v-model="agentForm.phone" class="input" inputmode="tel" maxlength="20" /></div>
        <div class="field"><label for="agent-commission">Commission (%)</label><input id="agent-commission" v-model="agentForm.commission_percent" class="input" inputmode="decimal" required /></div>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Add agent' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialogs">Cancel</button>
      </div>
    </form>
    </AppDialog>

    <div class="card">
      <div class="card-header"><h2>Agents</h2></div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Agent</th><th>Commission</th><th>Float</th><th>Status</th><th><span class="sr-only">Open</span></th></tr></thead>
          <tbody>
            <tr v-for="agent in agents" :key="agent.id">
              <td><div class="cell-primary">{{ agent.name }}</div><div class="cell-secondary">{{ agent.phone || 'no phone' }}</div></td>
              <td>{{ (agent.commission_bp / 100).toFixed(2) }}%</td>
              <td>{{ formatKes(agent.float_minor) }}</td>
              <td>{{ agent.status }}</td>
              <td><button class="btn btn-outline btn-sm" type="button" @click="open(agent)">Open</button></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="!agents.length" text="No agents yet." />
      </div>
    </div>

    <template v-if="current">
      <div class="card">
        <div class="card-header">
          <div><h2>{{ current.name }}</h2><p class="description">Float {{ formatKes(current.float_minor) }}</p></div>
          <div class="actions">
            <button class="btn btn-outline" type="button" :disabled="busy" @click="openStatement">Statement</button>
            <template v-if="canManage">
            <button class="btn btn-outline" type="button" :disabled="busy" @click="openDialog('topup')">Top up float</button>
            <button class="btn" type="button" :disabled="busy" @click="openDialog('batch')">New voucher batch</button>
            </template>
          </div>
        </div>
      </div>

      <AppDialog v-if="dialog === 'statement' && current" wide :title="'Statement · ' + current.name" @close="closeDialogs">
        <div class="stack">
          <p v-if="error" class="error-text" role="alert">{{ error }}</p>
          <p v-else-if="!statement" class="muted">Loading…</p>
          <template v-if="statement">
            <p class="description">
              Float now <strong>{{ formatKes(statement.float_minor) }}</strong>.
              Topped up {{ formatKes(statement.topups_minor) }}, bought batches {{ formatKes(statement.batches_minor) }},
              earned commission {{ formatKes(statement.commission_minor) }}<template v-if="statement.refunds_minor">, refunded {{ formatKes(statement.refunds_minor) }}</template>.
            </p>
            <div class="table-wrap">
              <table>
                <thead><tr><th>When</th><th>What</th><th class="num">Amount</th><th class="num">Float after</th></tr></thead>
                <tbody>
                  <tr v-for="l in statement.lines" :key="l.id">
                    <td>{{ formatTime(l.created_at) }}</td>
                    <td>{{ kindLabel[l.kind] ?? l.kind }}</td>
                    <td class="num">{{ l.amount_minor < 0 ? '−' : '+' }}{{ formatKes(Math.abs(l.amount_minor)) }}</td>
                    <td class="num">{{ formatKes(l.balance_minor) }}</td>
                  </tr>
                </tbody>
              </table>
              <Empty v-if="!statement.lines.length" text="Nothing yet." />
            </div>
          </template>
          <div class="dialog-actions"><button class="btn btn-outline" type="button" @click="closeDialogs">Close</button></div>
        </div>
      </AppDialog>

      <AppDialog v-if="dialog === 'topup' && current" :title="'Top up float · ' + current.name" :busy="busy" @close="closeDialogs">
        <form class="dialog-form" aria-label="Top up float" @submit.prevent="topUp">
          <p v-if="error" class="error-text" role="alert">{{ error }}</p>
          <div class="field"><label for="top-amount">Top up (KES)</label><input id="top-amount" v-model="topForm.amount" class="input" inputmode="decimal" placeholder="5000" required /></div>
          <div class="field"><label for="top-method">Received by</label>
            <select id="top-method" v-model="topForm.method" class="input"><option value="cash">Cash</option><option value="mpesa">M-Pesa</option><option value="bank">Bank</option></select></div>
          <div class="field"><label for="top-ref">Reference (M-Pesa or bank)</label><input id="top-ref" v-model="topForm.reference" class="input" maxlength="64" /></div>
          <div class="dialog-actions">
            <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Top up float' }}</button>
            <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialogs">Cancel</button>
          </div>
        </form>
      </AppDialog>

      <AppDialog v-if="dialog === 'batch' && current" title="New voucher batch" :busy="busy" @close="closeDialogs">
        <form class="dialog-form" aria-label="New voucher batch" @submit.prevent="createBatch">
          <p v-if="error" class="error-text" role="alert">{{ error }}</p>
          <p class="hint">Paid from the agent's float at full value. The codes appear once, right after you create the batch.</p>
          <div class="field"><label for="batch-plan">Pass</label>
            <select id="batch-plan" v-model="batchForm.plan_id" class="input" required>
              <option v-for="plan in hotspotPlans" :key="plan.id" :value="plan.id">{{ plan.name }} ({{ formatKes(plan.price_minor) }})</option>
            </select></div>
          <div class="field"><label for="batch-qty">How many (1 to 500)</label><input id="batch-qty" v-model.number="batchForm.quantity" class="input" type="number" min="1" max="500" required /></div>
          <div class="field"><label for="batch-days">Valid for (days)</label><input id="batch-days" v-model.number="batchForm.expires_in_days" class="input" type="number" min="1" max="730" required /></div>
          <div class="dialog-actions">
            <button class="btn" type="submit" :disabled="busy || !hotspotPlans.length">{{ busy ? 'Creating…' : 'Create batch' }}</button>
            <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialogs">Cancel</button>
          </div>
        </form>
      </AppDialog>

      <AppDialog v-if="viewBatch" :title="`${viewBatch.plan_name} vouchers`" @close="viewBatch = null">
        <div class="stack">
          <p class="description">Codes are not kept, so only the last four characters show. The newest state of each voucher is listed.</p>
          <div class="table-wrap">
            <table>
              <thead><tr><th>Ends with</th><th>State</th><th>Redeemed</th></tr></thead>
              <tbody>
                <tr v-for="v in batchVouchers" :key="v.id">
                  <td><code>…{{ v.last4 }}</code></td><td>{{ v.state }}</td><td>{{ v.redeemed_at ? formatTime(v.redeemed_at) : '' }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <div class="dialog-actions"><button class="btn btn-outline" type="button" @click="viewBatch = null">Close</button></div>
        </div>
      </AppDialog>

      <AppDialog v-if="issued" title="Codes (shown once)" @close="issued = null">
        <div class="stack" role="status">
          <p class="description">Download them now. They cannot be shown again.</p>
          <div class="actions"><button class="btn" type="button" @click="download">Download CSV</button><button class="btn btn-outline" type="button" @click="printCards">Print cards</button></div>
          <ul class="codes"><li v-for="code in issued.codes" :key="code">{{ code }}</li></ul>
          <div class="dialog-actions"><button class="btn btn-outline" type="button" @click="issued = null">Close</button></div>
        </div>
      </AppDialog>

      <AppDialog v-if="canVoid && voidBatch" :title="'Void unused vouchers: ' + voidBatch.plan_name" :busy="busy" @close="closeDialogs">
      <form class="dialog-form" data-testid="void-form" @submit.prevent="requestVoid">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="span-2">
          <p class="hint">Unused vouchers stop working and their full value ({{ formatKes(voidBatch.face_minor) }} each) goes back to the agent's float. Used and expired vouchers are never voided. A second person approves before anything changes.</p>
        </div>
          <div class="field"><label for="void-mode">Which vouchers</label>
            <select id="void-mode" v-model="voidForm.mode" class="input">
              <option value="all">All unused ({{ voidBatch.issued }})</option>
              <option value="count">A number of unused</option>
              <option value="codes">Chosen codes (all or nothing)</option>
            </select></div>
          <div v-if="voidForm.mode === 'count'" class="field"><label for="void-count">How many</label>
            <input id="void-count" v-model.number="voidForm.count" class="input" type="number" min="1" :max="Math.min(500, voidBatch.issued)" required /></div>
          <div v-if="voidForm.mode === 'codes'" class="field"><label for="void-codes">Codes (one per line, up to 500)</label>
            <textarea id="void-codes" v-model="voidForm.codes" class="input" rows="4" required></textarea>
            <p class="description">If any of these has been used since, none are voided.</p></div>
          <div class="field"><label for="void-reason">Reason</label>
            <select id="void-reason" v-model="voidForm.reason_code" class="input">
              <option v-for="(label, key) in reasons" :key="key" :value="key">{{ label }}</option>
            </select></div>
          <div class="field"><label for="void-note">Note{{ voidForm.reason_code === 'other' ? ' (required)' : '' }}</label>
            <input id="void-note" v-model="voidForm.reason_note" class="input" maxlength="200" :required="voidForm.reason_code === 'other'" /></div>
          <div class="dialog-actions">
            <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Working…' : 'Request void' }}</button>
            <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialogs">Close</button>
          </div>
      </form>
      </AppDialog>

      <div class="card">
        <div class="card-header"><h2>Batches</h2></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Pass</th><th>Value each</th><th>Made</th><th>Unused</th><th>Redeemed</th><th>Expired</th><th>Voided</th><th>Expires</th><th><span class="sr-only">Vouchers</span></th><th v-if="canVoid"><span class="sr-only">Void</span></th></tr></thead>
            <tbody>
              <tr v-for="batch in batches" :key="batch.id">
                <td><div class="cell-primary">{{ batch.plan_name }}</div><div class="cell-secondary">{{ formatDuration(batch.duration_minutes) }}</div></td>
                <td>{{ formatKes(batch.face_minor) }}</td>
                <td>{{ batch.quantity }}</td>
                <td>{{ batch.issued }}</td>
                <td>{{ batch.redeemed }}</td>
                <td>{{ batch.expired }}</td>
                <td>{{ batch.voided }}</td>
                <td>{{ formatTime(batch.expires_at) }}</td>
                <td><button class="btn btn-outline btn-sm" type="button" @click="openVouchers(batch)">List</button></td>
                <td v-if="canVoid"><button class="btn btn-outline btn-sm" type="button" :disabled="!batch.issued" @click="startVoid(batch)">Void…</button></td>
              </tr>
            </tbody>
          </table>
          <Empty v-if="!batches.length" text="No batches yet." />
        </div>
      </div>

      <div v-if="voids.length" class="card" data-testid="void-list">
        <div class="card-header"><h2>Voids</h2><p class="description">Nothing moves until a second person approves. A sole owner may approve their own.</p></div>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Request</th><th>Status</th><th>Result</th><th>Asked</th><th><span class="sr-only">Actions</span></th></tr></thead>
            <tbody>
              <tr v-for="item in voids" :key="item.id">
                <td><div class="cell-primary">{{ describe(item) }}</div><div class="cell-secondary">{{ item.reason_note }}</div></td>
                <td>{{ item.state }}<span v-if="item.self_approved"> (self-approved)</span></td>
                <td>
                  <template v-if="item.state === 'executed'">{{ item.voided_count }} voided, {{ item.skipped_count }} skipped, {{ formatKes(item.refund_minor ?? 0) }} refunded</template>
                  <template v-else-if="item.state === 'rejected'">{{ item.decision_note ? item.decision_note.replace(/_/g, ' ') : 'rejected by an approver' }}</template>
                  <template v-else-if="item.state === 'requested'">Waiting for approval{{ item.requested_by === me ? ' (your request)' : '' }}</template>
                </td>
                <td>{{ formatTime(item.created_at) }}</td>
                <td>
                  <div v-if="item.state === 'requested'" class="actions">
                    <button v-if="canApprove" class="btn btn-sm" type="button" :disabled="busy" @click="decide(item, 'approve')">Approve</button>
                    <button v-if="canApprove" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="decide(item, 'reject')">Reject</button>
                    <button v-if="item.requested_by === me" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="decide(item, 'cancel')">Cancel</button>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 10px; }
.stack > * { flex-shrink: 0; }
.codes { columns: 2 220px; list-style: none; padding: 0; margin: 12px 0 0; font-family: ui-monospace, monospace; }
.sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
</style>
