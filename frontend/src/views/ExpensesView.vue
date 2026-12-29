<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import RowActions, { type Action } from '../components/RowActions.vue'
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { api, ApiError, formatKes, parseKes, type Account, type Expense } from '../api'
import { can } from '../session'
import { notify } from '../ui'

const canPost = computed(() => can('journal.post'))
const canVoid = computed(() => can('journal.reverse'))
const rows = ref<Expense[]>([])
const categories = ref<Account[]>([])
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const adding = ref(false)
const voiding = ref<Expense | null>(null)

// Monthly bills the ISP expects to pay: a reminder only says "usually due on day N".
type Reminder = {
  id: string; account_id: string; category: string; label: string; supplier: string
  amount_minor: number | null; day_of_month: number; active: boolean; status: 'paid' | 'due' | 'soon' | 'later'
}
const reminders = ref<Reminder[]>([])
const addingReminder = ref(false)
const reminderForm = reactive({ account_id: '', label: '', supplier: '', amount: '', day_of_month: 1 })
const statusLabel: Record<Reminder['status'], string> = { paid: 'Paid this month', due: 'Due', soon: 'Due soon', later: 'Later this month' }
const statusBadge: Record<Reminder['status'], string> = { paid: 'badge-success', due: 'badge-destructive', soon: 'badge-warning', later: 'badge-outline' }
const dueCount = computed(() => reminders.value.filter((r) => r.active && r.status === 'due').length)

async function loadReminders() {
  try {
    reminders.value = await api<Reminder[]>('GET', '/expenses/reminders')
  } catch {
    reminders.value = []
  }
}
function openReminder() {
  error.value = ''
  Object.assign(reminderForm, { account_id: categories.value[0]?.id ?? '', label: '', supplier: '', amount: '', day_of_month: 1 })
  addingReminder.value = true
}
async function saveReminder() {
  let amount: number | null = null
  if (reminderForm.amount.trim()) {
    amount = parseKes(reminderForm.amount)
    if (amount === null || amount < 1) { error.value = 'Enter an amount such as 1500, or leave it empty.'; return }
  }
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/expenses/reminders', {
      account_id: reminderForm.account_id, label: reminderForm.label, supplier: reminderForm.supplier,
      amount_minor: amount, day_of_month: reminderForm.day_of_month,
    })
    addingReminder.value = false
    notify('success', 'created')
    await loadReminders()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
async function setReminder(r: Reminder, active: boolean) {
  busy.value = true
  try {
    await api('POST', `/expenses/reminders/${r.id}`, { active })
    notify('success', 'updated')
    await loadReminders()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
// Open the add-expense window already filled in from a reminder.
function payReminder(r: Reminder) {
  openAdd()
  form.account_id = r.account_id
  form.supplier = r.supplier
  if (r.amount_minor) form.amount = String(r.amount_minor / 100)
}

// Today in Nairobi, as YYYY-MM-DD.
const today = () => new Intl.DateTimeFormat('en-CA', { timeZone: 'Africa/Nairobi' }).format(new Date())
const monthStart = () => today().slice(0, 8) + '01'
const from = ref(monthStart())
const to = ref(today())
const find = ref('')
const categoryFilter = ref('')
// One key per draft: a double-click or retry records the expense once.
const key = ref(crypto.randomUUID())
const form = reactive({ account_id: '', amount: '', paid_on: today(), method: 'mpesa', supplier: '', note: '' })

const shown = computed(() => {
  const q = find.value.trim().toLowerCase()
  return rows.value.filter((r) => (!categoryFilter.value || r.account_id === categoryFilter.value)
    && (!q || r.supplier.toLowerCase().includes(q) || r.note.toLowerCase().includes(q)))
})
const total = computed(() => shown.value.filter((r) => !r.voided).reduce((sum, r) => sum + r.amount_minor, 0))
const methodLabel: Record<string, string> = { cash: 'Cash', mpesa: 'M-Pesa', bank: 'Bank', other: 'Other' }

async function load() {
  loading.value = true
  error.value = ''
  try {
    const params = new URLSearchParams()
    if (from.value) params.set('from', from.value)
    if (to.value) params.set('to', to.value)
    rows.value = await api<Expense[]>('GET', '/expenses?' + params.toString())
    if (!categories.value.length) {
      // Cost categories first (5xxx); the billing adjustment accounts are not where you record a bill.
      categories.value = (await api<Account[]>('GET', '/accounts')).filter((a) => a.kind === 'expense')
        .sort((a, b) => Number(b.code >= '5000') - Number(a.code >= '5000') || a.code.localeCompare(b.code))
    }
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function openAdd() {
  error.value = ''
  key.value = crypto.randomUUID()
  Object.assign(form, { account_id: categories.value[0]?.id ?? '', amount: '', paid_on: today(), method: 'mpesa', supplier: '', note: '' })
  adding.value = true
}

async function save() {
  const minor = parseKes(form.amount)
  if (minor === null || minor < 1) { error.value = 'Enter an amount such as 1500 or 1500.50.'; return }
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/expenses', {
      account_id: form.account_id, method: form.method, amount_minor: minor, paid_on: form.paid_on,
      supplier: form.supplier, note: form.note, idempotency_key: key.value,
    })
    adding.value = false
    notify('success', 'created')
    await Promise.all([load(), loadReminders()])
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function confirmVoid() {
  const row = voiding.value
  if (!row) return
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/expenses/${row.id}/void`, {})
    voiding.value = null
    notify('success', 'updated')
    await Promise.all([load(), loadReminders()])
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

const actions = (row: Expense): Action[] =>
  canVoid.value && !row.voided ? [{ key: 'void', label: 'Void expense', destructive: true, icon: 'ban', short: 'Void' }] : []

watch([from, to], load)
onMounted(() => { void load(); void loadReminders() })
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Expenses</h1>
        <p class="muted">What this ISP pays out. Each expense goes into the journal; a mistake is voided, not edited.</p>
      </div>
      <button v-if="canPost" class="btn" type="button" :disabled="!categories.length" @click="openAdd">Add expense</button>
    </div>
    <p v-if="error && !adding && !voiding && !addingReminder" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="adding" title="Add expense" :busy="busy" @close="adding = false">
      <form class="dialog-form" aria-label="New expense" @submit.prevent="save">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="ex-cat">Category</label>
          <select id="ex-cat" v-model="form.account_id" class="input" required><option v-for="c in categories" :key="c.id" :value="c.id">{{ c.name }}</option></select>
        </div>
        <div class="field"><label for="ex-amt">Amount (KES)</label><input id="ex-amt" v-model="form.amount" class="input" inputmode="decimal" required placeholder="1500" autocomplete="off" /></div>
        <div class="field"><label for="ex-date">Date paid</label><input id="ex-date" v-model="form.paid_on" class="input" type="date" :max="today()" required /></div>
        <div class="field"><label for="ex-method">Paid from</label>
          <select id="ex-method" v-model="form.method" class="input"><option value="mpesa">M-Pesa</option><option value="cash">Cash</option><option value="bank">Bank</option><option value="other">Other</option></select>
        </div>
        <div class="field"><label for="ex-sup">Paid to (optional)</label><input id="ex-sup" v-model="form.supplier" class="input" maxlength="120" autocomplete="off" /></div>
        <div class="field"><label for="ex-note">Note (optional)</label><input id="ex-note" v-model="form.note" class="input" maxlength="500" autocomplete="off" /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save expense' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="adding = false">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="addingReminder" title="Add monthly reminder" :busy="busy" @close="addingReminder = false">
      <form class="dialog-form" aria-label="New reminder" @submit.prevent="saveReminder">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="rm-label">Name</label><input id="rm-label" v-model="reminderForm.label" class="input" maxlength="80" required placeholder="Office rent" autocomplete="off" /></div>
        <div class="field"><label for="rm-cat">Category</label>
          <select id="rm-cat" v-model="reminderForm.account_id" class="input" required><option v-for="c in categories" :key="c.id" :value="c.id">{{ c.name }}</option></select>
        </div>
        <div class="field"><label for="rm-day">Usually due on day</label>
          <select id="rm-day" v-model.number="reminderForm.day_of_month" class="input"><option v-for="d in 28" :key="d" :value="d">{{ d }}</option></select>
        </div>
        <div class="field"><label for="rm-amt">Usual amount (KES, optional)</label><input id="rm-amt" v-model="reminderForm.amount" class="input" inputmode="decimal" placeholder="15000" /></div>
        <div class="field span-2"><label for="rm-sup">Paid to (optional)</label><input id="rm-sup" v-model="reminderForm.supplier" class="input" maxlength="120" autocomplete="off" /></div>
        <p class="hint span-2">It turns to Paid when you record an expense in the same category and with the same "Paid to" this month.</p>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Add reminder' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="addingReminder = false">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="voiding" title="Void expense" :busy="busy" @close="voiding = null">
      <div class="stack">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <p>Void {{ formatKes(voiding.amount_minor) }} for {{ voiding.category }}<template v-if="voiding.supplier"> ({{ voiding.supplier }})</template>? It stays in the register marked voided, and a reversing entry is posted to the journal.</p>
        <div class="dialog-actions">
          <button class="btn" type="button" :disabled="busy" @click="confirmVoid">{{ busy ? 'Working…' : 'Void expense' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="voiding = null">Cancel</button>
        </div>
      </div>
    </AppDialog>

    <div v-if="reminders.length || canPost" class="card card-flush">
      <div class="card-header">
        <div>
          <h2>Monthly reminders</h2>
          <p class="description">Bills you pay every month.<template v-if="dueCount"> {{ dueCount }} due now.</template></p>
        </div>
        <button v-if="canPost" class="btn btn-outline btn-sm" type="button" :disabled="!categories.length" @click="openReminder">Add reminder</button>
      </div>
      <div class="table-wrap">
        <table v-if="reminders.length">
          <thead><tr><th>Bill</th><th>Day</th><th class="num">Usual amount</th><th>Status</th><th v-if="canPost">Actions</th></tr></thead>
          <tbody>
            <tr v-for="r in reminders" :key="r.id" :class="{ off: !r.active }">
              <td><div class="cell-primary">{{ r.label }}</div><div class="cell-secondary">{{ r.category }}<template v-if="r.supplier"> · {{ r.supplier }}</template></div></td>
              <td>{{ r.day_of_month }}</td>
              <td class="num">{{ r.amount_minor ? formatKes(r.amount_minor) : '—' }}</td>
              <td><span v-if="r.active" class="badge" :class="statusBadge[r.status]">{{ statusLabel[r.status] }}</span><span v-else class="badge badge-outline">Switched off</span></td>
              <td v-if="canPost" class="row-buttons">
                <button v-if="r.active && r.status !== 'paid'" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="payReminder(r)">Record payment</button>
                <button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="setReminder(r, !r.active)">{{ r.active ? 'Switch off' : 'Switch on' }}</button>
              </td>
            </tr>
          </tbody>
        </table>
        <Empty v-else text="No reminders yet. Add the bills you pay every month." />
      </div>
    </div>

    <div class="card card-flush">
      <div class="card-header filters">
        <label class="inline">From <input v-model="from" class="input" type="date" aria-label="From date" /></label>
        <label class="inline">To <input v-model="to" class="input" type="date" aria-label="To date" /></label>
        <select v-model="categoryFilter" class="input" aria-label="Filter by category">
          <option value="">All categories</option>
          <option v-for="c in categories" :key="c.id" :value="c.id">{{ c.name }}</option>
        </select>
        <input v-model="find" class="input" type="search" placeholder="Paid to or note" aria-label="Search expenses" maxlength="64" />
        <strong class="total">{{ formatKes(total) }}</strong>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Date</th><th>Category</th><th>Paid to</th><th>Paid from</th><th class="num">Amount</th><th v-if="canVoid">Actions</th></tr></thead>
          <tbody>
            <tr v-for="r in shown" :key="r.id" :class="{ voided: r.voided }">
              <td>{{ r.paid_on }}</td>
              <td><div class="cell-primary">{{ r.category }}</div><div v-if="r.note" class="cell-secondary">{{ r.note }}</div></td>
              <td>{{ r.supplier || '—' }}<span v-if="r.voided" class="badge badge-outline"> voided</span></td>
              <td>{{ methodLabel[r.method] ?? r.method }}</td>
              <td class="num">{{ formatKes(r.amount_minor) }}</td>
              <td v-if="canVoid"><RowActions :actions="actions(r)" :label="'Actions for expense on ' + r.paid_on" @select="voiding = r; error = ''" /></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="!shown.length" :loading="loading" :text="rows.length ? 'No expenses match.' : 'No expenses in this period.'" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.filters { display:flex; flex-wrap:wrap; gap:8px; align-items:center; }
.filters .input { width:auto; min-width:140px; }
.inline { display:inline-flex; align-items:center; gap:6px; font-size:13px; color:var(--muted-foreground); }
.total { margin-left:auto; font-variant-numeric:tabular-nums; }
.off td { color:var(--muted-foreground); }
.row-buttons { display:flex; gap:6px; flex-wrap:wrap; }
.voided td { color:var(--muted-foreground); text-decoration:line-through; }
.voided td:last-child, .voided .badge { text-decoration:none; }
</style>
