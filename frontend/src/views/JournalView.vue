<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import { computed, onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatMinor, formatTime, type Account, type JournalEntry } from '../api'
import { can } from '../session'

const accounts = ref<Account[]>([])
const entries = ref<JournalEntry[]>([])
const error = ref('')
// Which form window is open.
const dialog = ref<'entry' | 'account' | null>(null)
function openDialog(which: 'entry' | 'account') { error.value = ''; dialog.value = which }
function closeDialog() { dialog.value = null; error.value = '' }
const accountForm = reactive({ code: '', name: '', kind: 'asset' })
// A fresh key per submission; resubmitting the same draft reuses it, so a
// double-click cannot post twice.
const idempotencyKey = ref(crypto.randomUUID())
interface DraftLine { account_id: string; side: 'debit' | 'credit'; amount: string }
const draft = reactive<{ memo: string; lines: DraftLine[] }>({
  memo: '',
  lines: [
    { account_id: '', side: 'debit', amount: '' },
    { account_id: '', side: 'credit', amount: '' },
  ],
})

/** Shillings typed by a person, to integer cents. Never floating-point money. */
function toMinor(value: string): number | null {
  const match = /^\s*(\d{1,12})(?:\.(\d{1,2}))?\s*$/.exec(value)
  if (!match) return null
  return Number(match[1]) * 100 + Number((match[2] ?? '0').padEnd(2, '0'))
}

const totals = computed(() => {
  let debit = 0
  let credit = 0
  for (const line of draft.lines) {
    const minor = toMinor(line.amount) ?? 0
    if (line.side === 'debit') debit += minor
    else credit += minor
  }
  return { debit, credit, balanced: debit > 0 && debit === credit }
})

async function load() {
  error.value = ''
  try {
    accounts.value = await api<Account[]>('GET', '/accounts')
    entries.value = await api<JournalEntry[]>('GET', '/journal/entries?limit=50')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function addAccount() {
  error.value = ''
  try {
    await api('POST', '/accounts', { ...accountForm })
    Object.assign(accountForm, { code: '', name: '', kind: 'asset' })
    dialog.value = null
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

async function post() {
  error.value = ''
  const lines = draft.lines.map((line) => {
    const minor = toMinor(line.amount) ?? 0
    return { account_id: line.account_id, debit_minor: line.side === 'debit' ? minor : 0, credit_minor: line.side === 'credit' ? minor : 0 }
  })
  try {
    await api('POST', '/journal/entries', { idempotency_key: idempotencyKey.value, memo: draft.memo, lines })
    idempotencyKey.value = crypto.randomUUID()
    draft.memo = ''
    draft.lines.forEach((line) => (line.amount = ''))
    dialog.value = null
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

async function reverse(entry: JournalEntry) {
  error.value = ''
  try {
    await api('POST', `/journal/entries/${entry.id}/reverse`, {})
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Journal</h1>
        <p class="muted">Every money movement as balanced debit and credit lines. Posted entries never change; mistakes are reversed.</p>
      </div>
      <button v-if="can('journal.post') && accounts.length >= 2" class="btn" type="button" @click="openDialog('entry')">Post an entry</button>
    </div>
    <p v-if="error && !dialog" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="dialog === 'entry'" wide title="Post an entry" @close="closeDialog">
    <form class="stack" aria-label="Post an entry" @submit.prevent="post">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="muted">Debits must equal credits. <span class="badge" :class="totals.balanced ? 'badge-success' : 'badge-outline'">{{ formatMinor(totals.debit) }} / {{ formatMinor(totals.credit) }}</span></p>
      <div class="lines">
        <div v-for="(line, i) in draft.lines" :key="i" class="form-grid">
          <select v-model="line.account_id" class="input" required :aria-label="`Account for line ${i + 1}`">
            <option value="" disabled>Account</option>
            <option v-for="a in accounts" :key="a.id" :value="a.id">{{ a.code }} · {{ a.name }}</option>
          </select>
          <select v-model="line.side" class="input" :aria-label="`Side for line ${i + 1}`">
            <option value="debit">Debit</option>
            <option value="credit">Credit</option>
          </select>
          <input v-model="line.amount" class="input num" inputmode="decimal" placeholder="0.00" required :aria-label="`Amount for line ${i + 1}`" />
        </div>
        <div class="form-grid">
          <input v-model="draft.memo" class="input" placeholder="Memo (e.g. M-Pesa receipt)" maxlength="500" />
          <button class="btn btn-outline" type="button" @click="draft.lines.push({ account_id: '', side: 'credit', amount: '' })">Add line</button>
          <button class="btn" type="submit" :disabled="!totals.balanced">Post</button>
        </div>
      </div>
    </form>
    </AppDialog>

    <div class="card card-flush">
      <div class="card-header"><h2>Entries</h2></div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Posted</th><th>Memo</th><th>Lines</th><th class="num">Amount</th><th></th></tr></thead>
          <tbody>
            <tr v-for="e in entries" :key="e.id">
              <td><div>{{ formatTime(e.posted_at) }}</div><div class="cell-secondary">{{ e.posted_by_email }}</div></td>
              <td>
                <div class="cell-primary">{{ e.memo || '—' }}</div>
                <div class="cell-secondary mono">{{ e.idempotency_key }}</div>
                <span v-if="e.reverses_entry_id" class="badge badge-warning">reversal</span>
                <span v-if="e.reversed_by" class="badge badge-outline">reversed</span>
              </td>
              <td class="mono">
                <div v-for="l in e.lines" :key="l.line_no">
                  {{ l.account_code }} {{ l.debit_minor ? 'Dr ' + formatMinor(l.debit_minor, e.currency) : 'Cr ' + formatMinor(l.credit_minor, e.currency) }}
                </div>
              </td>
              <td class="num">{{ formatMinor(e.lines.reduce((sum, l) => sum + l.debit_minor, 0), e.currency) }}</td>
              <td class="num">
                <button
                  v-if="can('journal.reverse') && !e.reverses_entry_id && !e.reversed_by"
                  class="btn btn-outline btn-sm"
                  type="button"
                  @click="reverse(e)"
                >
                  Reverse
                </button>
              </td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="entries.length === 0" text="No entries yet." />
      </div>
    </div>

    <div class="card card-flush">
      <div class="card-header">
        <div><h2>Accounts</h2><p class="description">Chart of accounts for this ISP</p></div>
        <button v-if="can('accounts.manage')" class="btn btn-outline btn-sm" type="button" @click="openDialog('account')">Add account</button>
      </div>
      <AppDialog v-if="dialog === 'account'" title="Add account" @close="closeDialog">
        <form class="dialog-form" aria-label="Add account" @submit.prevent="addAccount">
          <p v-if="error" class="error-text" role="alert">{{ error }}</p>
          <div class="field"><label for="acc-code">Code</label><input id="acc-code" v-model="accountForm.code" class="input" placeholder="1000" required /></div>
          <div class="field"><label for="acc-name">Name</label><input id="acc-name" v-model="accountForm.name" class="input" placeholder="M-Pesa paybill" required /></div>
          <div class="field"><label for="acc-kind">Kind</label>
            <select id="acc-kind" v-model="accountForm.kind" class="input">
              <option value="asset">Asset</option>
              <option value="liability">Liability</option>
              <option value="equity">Equity</option>
              <option value="income">Income</option>
              <option value="expense">Expense</option>
            </select>
          </div>
          <div class="dialog-actions">
            <button class="btn" type="submit">Add account</button>
            <button class="btn btn-outline" type="button" @click="closeDialog">Cancel</button>
          </div>
        </form>
      </AppDialog>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Code</th><th>Name</th><th>Kind</th></tr></thead>
          <tbody>
            <tr v-for="a in accounts" :key="a.id"><td class="mono">{{ a.code }}</td><td>{{ a.name }}</td><td class="muted">{{ a.kind }}</td></tr>
          </tbody>
        </table>
        <Empty v-if="accounts.length === 0" text="No accounts yet." />
      </div>
    </div>
  </div>
</template>

<style scoped>
.lines { display: flex; flex-direction: column; gap: 8px; }
</style>
