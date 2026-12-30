<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { ApiError, api } from '../api'
import AppDialog from '../components/AppDialog.vue'
import Empty from '../components/Empty.vue'
import { can } from '../session'
import { notify } from '../ui'

// What the ISP keeps in stock: items, plus the categories and suppliers they belong to.
type Category = { id: string; name: string; active: boolean; items: number }
type Supplier = { id: string; name: string; phone: string; email: string; notes: string; active: boolean; items: number }
type Item = {
  id: string; name: string; sku: string; unit: string; category_id: string | null; category: string | null
  supplier_id: string | null; supplier: string | null; reorder_level: number; notes: string; active: boolean
}
type Stock = { item_id: string; name: string; sku: string; unit: string; category: string | null; reorder_level: number; active: boolean; quantity: number; low: boolean }
type Movement = { id: string; item_id: string; item: string; unit: string; kind: string; delta: number; unit_cost_minor: number | null; supplier: string | null; reference: string; note: string; by: string | null; created_at: string }
const kindLabel: Record<string, string> = { purchase: 'Bought', return: 'Returned', issue: 'Used', damaged: 'Damaged', count_up: 'Count correction (more)', count_down: 'Count correction (less)' }
type ReportLine = { item_id: string; name: string; unit: string; category: string | null; opening: number; bought: number; returned: number; used: number; damaged: number; corrections: number; closing: number; spent_minor: number; last_cost_minor: number | null; value_minor: number | null }
type Report = { from: string; to: string; lines: ReportLine[]; spent_minor: number; value_minor: number; unpriced: number }
const report = ref<Report | null>(null)
const range = reactive({ from: '', to: '' })
const reportError = ref('')
async function loadReport() {
  reportError.value = ''
  try {
    const q = new URLSearchParams()
    if (range.from) q.set('from', range.from)
    if (range.to) q.set('to', range.to)
    report.value = await api<Report>('GET', `/inventory/report${q.size ? `?${q}` : ''}`)
    range.from = report.value.from
    range.to = report.value.to
  } catch (e) {
    reportError.value = e instanceof ApiError ? e.message : 'Could not load the report'
  }
}
const stock = ref<Stock[]>([])
const log = ref<Movement[]>([])
const move = reactive({ item_id: '', kind: 'purchase', quantity: 1, unit_cost: '', supplier_id: '', reference: '', note: '' })
const money = (minor: number) => `KES ${(minor / 100).toLocaleString('en-KE', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`
const lowCount = computed(() => stock.value.filter((r) => r.low).length)
const items = ref<Item[]>([])
const categories = ref<Category[]>([])
const suppliers = ref<Supplier[]>([])
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const canManage = computed(() => can('inventory.manage'))
const tab = ref<'stock' | 'log' | 'report' | 'items' | 'categories' | 'suppliers'>('stock')
const dialog = ref<'' | 'item' | 'category' | 'supplier' | 'move'>('')
const editing = ref<string | null>(null)

const itemForm = reactive({ name: '', sku: '', unit: 'pcs', category_id: '', supplier_id: '', reorder_level: 0, notes: '', active: true })
const categoryForm = reactive({ name: '', active: true })
const supplierForm = reactive({ name: '', phone: '', email: '', notes: '', active: true })
const activeCategories = computed(() => categories.value.filter((c) => c.active))
const activeSuppliers = computed(() => suppliers.value.filter((s) => s.active))

async function load() {
  loading.value = true
  try {
    ;[stock.value, log.value, items.value, categories.value, suppliers.value] = await Promise.all([
      api<Stock[]>('GET', '/inventory/stock'),
      api<Movement[]>('GET', '/inventory/movements'),
      api<Item[]>('GET', '/inventory/items'),
      api<Category[]>('GET', '/inventory/categories'),
      api<Supplier[]>('GET', '/inventory/suppliers'),
    ])
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    loading.value = false
  }
}
function openMove(itemId = '') {
  error.value = ''
  editing.value = null
  Object.assign(move, { item_id: itemId, kind: 'purchase', quantity: 1, unit_cost: '', supplier_id: '', reference: '', note: '' })
  dialog.value = 'move'
}
async function saveMove() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const cost = move.kind === 'purchase' && move.unit_cost !== '' ? Math.round(Number(move.unit_cost) * 100) : null
    if (cost !== null && !Number.isFinite(cost)) throw new ApiError(400, 'bad_cost', 'Enter the cost as a number')
    await api('POST', '/inventory/movements', {
      item_id: move.item_id, kind: move.kind, quantity: Number(move.quantity), reference: move.reference, note: move.note,
      unit_cost_minor: cost, supplier_id: move.kind === 'purchase' && move.supplier_id ? move.supplier_id : null,
    })
    dialog.value = ''
    notify('success', 'created')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not record that'
  } finally {
    busy.value = false
  }
}
function open(kind: 'item' | 'category' | 'supplier', row?: Item | Category | Supplier) {
  error.value = ''
  editing.value = row?.id ?? null
  if (kind === 'item') {
    const r = row as Item | undefined
    Object.assign(itemForm, r
      ? { name: r.name, sku: r.sku, unit: r.unit, category_id: r.category_id ?? '', supplier_id: r.supplier_id ?? '', reorder_level: r.reorder_level, notes: r.notes, active: r.active }
      : { name: '', sku: '', unit: 'pcs', category_id: '', supplier_id: '', reorder_level: 0, notes: '', active: true })
  } else if (kind === 'category') {
    const r = row as Category | undefined
    Object.assign(categoryForm, r ? { name: r.name, active: r.active } : { name: '', active: true })
  } else {
    const r = row as Supplier | undefined
    Object.assign(supplierForm, r
      ? { name: r.name, phone: r.phone, email: r.email, notes: r.notes, active: r.active }
      : { name: '', phone: '', email: '', notes: '', active: true })
  }
  dialog.value = kind
}
async function save() {
  if (busy.value || !dialog.value) return
  busy.value = true
  error.value = ''
  const kind = dialog.value
  const path = `/inventory/${kind === 'item' ? 'items' : kind === 'category' ? 'categories' : 'suppliers'}`
  const body = kind === 'item'
    ? { ...itemForm, category_id: itemForm.category_id || null, supplier_id: itemForm.supplier_id || null, reorder_level: Number(itemForm.reorder_level) || 0 }
    : kind === 'category' ? { ...categoryForm } : { ...supplierForm }
  try {
    await api(editing.value ? 'PUT' : 'POST', editing.value ? `${path}/${editing.value}` : path, body)
    dialog.value = ''
    notify('success', editing.value ? 'updated' : 'created')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not save'
  } finally {
    busy.value = false
  }
}
onMounted(load)
const moneyOpt = (minor: number | null) => (minor === null ? '—' : money(minor))
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Inventory</h1>
        <p class="muted">What you keep in stock, where it comes from and how it is grouped. Items are switched off, never deleted, so history keeps its names.</p>
      </div>
      <button v-if="canManage && (tab === 'stock' || tab === 'log')" class="btn" type="button" @click="openMove()">Record stock</button>
      <button v-else-if="canManage && tab !== 'report'" class="btn" type="button" @click="open(tab === 'items' ? 'item' : tab === 'categories' ? 'category' : 'supplier')">
        {{ tab === 'items' ? 'Add item' : tab === 'categories' ? 'Add category' : 'Add supplier' }}
      </button>
    </div>
    <div class="tabs" role="tablist">
      <button v-for="t in (['stock', 'log', 'report', 'items', 'categories', 'suppliers'] as const)" :key="t" class="tab" :class="{ active: tab === t }" role="tab" :aria-selected="tab === t" type="button" @click="tab = t; if (t === 'report' && !report) void loadReport()">
        {{ t === 'stock' ? (lowCount ? `Stock (${lowCount} low)` : 'Stock') : t === 'log' ? 'Movements' : t === 'report' ? 'Report' : t === 'items' ? 'Items' : t === 'categories' ? 'Categories' : 'Suppliers' }}
      </button>
    </div>

    <div v-if="tab === 'report'" class="card card-flush">
      <form class="report-bar" aria-label="Report dates" @submit.prevent="loadReport">
        <label>From <input v-model="range.from" class="input" type="date" /></label>
        <label>To <input v-model="range.to" class="input" type="date" /></label>
        <button class="btn" type="submit">Show</button>
      </form>
      <p v-if="reportError" class="error-text pad" role="alert">{{ reportError }}</p>
      <template v-if="report">
        <div class="totals">
          <div><span class="muted">Spent on purchases</span><strong>{{ money(report.spent_minor) }}</strong></div>
          <div><span class="muted">Stock value at the end</span><strong>{{ money(report.value_minor) }}</strong></div>
          <div v-if="report.unpriced"><span class="muted">Items with no cost</span><strong>{{ report.unpriced }}</strong></div>
        </div>
        <p v-if="report.unpriced" class="hint pad">Value uses each item's newest purchase cost. Items with stock but no recorded cost are left out of it.</p>
        <div class="table-wrap">
          <table v-if="report.lines.length">
            <thead><tr><th>Item</th><th>Start</th><th>Bought</th><th>Returned</th><th>Used</th><th>Damaged</th><th>Corrections</th><th>End</th><th>Spent</th><th>Cost each</th><th>Value</th></tr></thead>
            <tbody>
              <tr v-for="r in report.lines" :key="r.item_id">
                <td>{{ r.name }}</td><td>{{ r.opening }}</td><td>{{ r.bought }}</td><td>{{ r.returned }}</td><td>{{ r.used }}</td><td>{{ r.damaged }}</td>
                <td>{{ r.corrections > 0 ? '+' : '' }}{{ r.corrections }}</td><td><strong>{{ r.closing }}</strong> {{ r.unit }}</td>
                <td>{{ r.spent_minor ? money(r.spent_minor) : '—' }}</td><td>{{ moneyOpt(r.last_cost_minor) }}</td><td>{{ moneyOpt(r.value_minor) }}</td>
              </tr>
            </tbody>
          </table>
          <p v-else class="empty">No stock records in this period.</p>
        </div>
      </template>
    </div>

    <div v-if="tab !== 'report'" class="card card-flush">
      <div class="table-wrap">
        <table v-if="tab === 'stock' && stock.length">
          <thead><tr><th>Item</th><th>Category</th><th>On hand</th><th>Reorder at</th><th>Status</th><th v-if="canManage"></th></tr></thead>
          <tbody>
            <tr v-for="r in stock" :key="r.item_id" :class="{ off: !r.active }">
              <td>{{ r.name }}<span v-if="r.sku" class="mono muted"> · {{ r.sku }}</span></td><td>{{ r.category ?? '—' }}</td>
              <td><strong>{{ r.quantity }}</strong> {{ r.unit }}</td><td>{{ r.reorder_level }}</td>
              <td><span class="badge" :class="!r.active ? 'badge-outline' : r.low ? 'badge-warning' : 'badge-success'">{{ !r.active ? 'Off' : r.low ? 'Low' : 'OK' }}</span></td>
              <td v-if="canManage"><button v-if="r.active" class="btn btn-ghost btn-sm" type="button" @click="openMove(r.item_id)">Record</button></td>
            </tr>
          </tbody>
        </table>
        <table v-else-if="tab === 'log' && log.length">
          <thead><tr><th>When</th><th>Item</th><th>What</th><th>Change</th><th>Cost each</th><th>Supplier</th><th>Reference</th><th>By</th></tr></thead>
          <tbody>
            <tr v-for="r in log" :key="r.id">
              <td>{{ new Date(r.created_at).toLocaleString('en-KE', { timeZone: 'Africa/Nairobi', dateStyle: 'medium', timeStyle: 'short' }) }}</td>
              <td>{{ r.item }}</td><td>{{ kindLabel[r.kind] ?? r.kind }}</td>
              <td :class="r.delta > 0 ? 'in' : 'out'">{{ r.delta > 0 ? '+' : '' }}{{ r.delta }} {{ r.unit }}</td>
              <td>{{ r.unit_cost_minor === null ? '—' : money(r.unit_cost_minor) }}</td><td>{{ r.supplier ?? '—' }}</td>
              <td>{{ r.reference || r.note || '—' }}</td><td>{{ r.by ?? '—' }}</td>
            </tr>
          </tbody>
        </table>
        <table v-else-if="tab === 'items' && items.length">
          <thead><tr><th>Item</th><th>Code</th><th>Category</th><th>Supplier</th><th>Unit</th><th>Reorder at</th><th>Status</th><th v-if="canManage"></th></tr></thead>
          <tbody>
            <tr v-for="r in items" :key="r.id">
              <td>{{ r.name }}</td><td class="mono">{{ r.sku || '—' }}</td><td>{{ r.category ?? '—' }}</td><td>{{ r.supplier ?? '—' }}</td>
              <td>{{ r.unit }}</td><td>{{ r.reorder_level }}</td>
              <td><span class="badge" :class="r.active ? 'badge-success' : 'badge-outline'">{{ r.active ? 'In use' : 'Off' }}</span></td>
              <td v-if="canManage"><button class="btn btn-ghost btn-sm" type="button" @click="open('item', r)">Edit</button></td>
            </tr>
          </tbody>
        </table>
        <table v-else-if="tab === 'categories' && categories.length">
          <thead><tr><th>Category</th><th>Items</th><th>Status</th><th v-if="canManage"></th></tr></thead>
          <tbody>
            <tr v-for="r in categories" :key="r.id">
              <td>{{ r.name }}</td><td>{{ r.items }}</td>
              <td><span class="badge" :class="r.active ? 'badge-success' : 'badge-outline'">{{ r.active ? 'In use' : 'Off' }}</span></td>
              <td v-if="canManage"><button class="btn btn-ghost btn-sm" type="button" @click="open('category', r)">Edit</button></td>
            </tr>
          </tbody>
        </table>
        <table v-else-if="tab === 'suppliers' && suppliers.length">
          <thead><tr><th>Supplier</th><th>Phone</th><th>Email</th><th>Items</th><th>Status</th><th v-if="canManage"></th></tr></thead>
          <tbody>
            <tr v-for="r in suppliers" :key="r.id">
              <td>{{ r.name }}</td><td>{{ r.phone || '—' }}</td><td>{{ r.email || '—' }}</td><td>{{ r.items }}</td>
              <td><span class="badge" :class="r.active ? 'badge-success' : 'badge-outline'">{{ r.active ? 'In use' : 'Off' }}</span></td>
              <td v-if="canManage"><button class="btn btn-ghost btn-sm" type="button" @click="open('supplier', r)">Edit</button></td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" :text="tab === 'stock' ? 'Add items first, then record stock.' : tab === 'log' ? 'No stock movements yet.' : tab === 'items' ? 'No items yet.' : tab === 'categories' ? 'No categories yet.' : 'No suppliers yet.'" />
      </div>
    </div>

    <AppDialog v-if="dialog === 'move'" title="Record stock" :busy="busy" wide @close="dialog = ''">
      <form class="dialog-form" aria-label="Record stock" @submit.prevent="saveMove">
        <div class="field"><label for="m-item">Item</label>
          <select id="m-item" v-model="move.item_id" class="input" required><option value="" disabled>Choose an item</option><option v-for="s in stock.filter((x) => x.active)" :key="s.item_id" :value="s.item_id">{{ s.name }} ({{ s.quantity }} {{ s.unit }})</option></select></div>
        <div class="field"><label for="m-kind">What happened</label>
          <select id="m-kind" v-model="move.kind" class="input"><option v-for="(label, key) in kindLabel" :key="key" :value="key">{{ label }}</option></select></div>
        <div class="field"><label for="m-qty">Quantity</label><input id="m-qty" v-model="move.quantity" class="input" type="number" min="1" max="1000000" required /></div>
        <div class="field"><label for="m-ref">Reference (optional)</label><input id="m-ref" v-model="move.reference" class="input" maxlength="60" placeholder="Invoice, job or customer" /></div>
        <template v-if="move.kind === 'purchase'">
          <div class="field"><label for="m-cost">Cost each, KES (optional)</label><input id="m-cost" v-model="move.unit_cost" class="input" inputmode="decimal" /></div>
          <div class="field"><label for="m-sup">Supplier (optional)</label>
            <select id="m-sup" v-model="move.supplier_id" class="input"><option value="">None</option><option v-for="s in activeSuppliers" :key="s.id" :value="s.id">{{ s.name }}</option></select></div>
        </template>
        <div class="field span-2"><label for="m-note">Note (optional)</label><input id="m-note" v-model="move.note" class="input" maxlength="200" /></div>
        <p class="hint span-2">Records cannot be edited. To fix a mistake, record a count correction.</p>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2"><button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = ''">Cancel</button><button class="btn" type="submit" :disabled="busy || !move.item_id">Record</button></div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'item'" :title="editing ? 'Edit item' : 'Add item'" :busy="busy" wide @close="dialog = ''">
      <form class="dialog-form" aria-label="Item" @submit.prevent="save">
        <div class="field"><label for="i-name">Name</label><input id="i-name" v-model="itemForm.name" class="input" maxlength="120" required /></div>
        <div class="field"><label for="i-sku">Code (optional)</label><input id="i-sku" v-model="itemForm.sku" class="input" maxlength="40" /></div>
        <div class="field"><label for="i-cat">Category</label>
          <select id="i-cat" v-model="itemForm.category_id" class="input"><option value="">None</option><option v-for="c in activeCategories" :key="c.id" :value="c.id">{{ c.name }}</option></select></div>
        <div class="field"><label for="i-sup">Supplier</label>
          <select id="i-sup" v-model="itemForm.supplier_id" class="input"><option value="">None</option><option v-for="s in activeSuppliers" :key="s.id" :value="s.id">{{ s.name }}</option></select></div>
        <div class="field"><label for="i-unit">Unit</label><input id="i-unit" v-model="itemForm.unit" class="input" maxlength="12" required /></div>
        <div class="field"><label for="i-re">Reorder at</label><input id="i-re" v-model="itemForm.reorder_level" class="input" type="number" min="0" max="1000000" /></div>
        <div class="field span-2"><label for="i-notes">Note (optional)</label><input id="i-notes" v-model="itemForm.notes" class="input" maxlength="200" /></div>
        <label class="check span-2"><input v-model="itemForm.active" type="checkbox" /> In use</label>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2"><button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = ''">Cancel</button><button class="btn" type="submit" :disabled="busy || !itemForm.name.trim()">Save</button></div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'category'" :title="editing ? 'Edit category' : 'Add category'" :busy="busy" @close="dialog = ''">
      <form class="dialog-form" aria-label="Category" @submit.prevent="save">
        <div class="field span-2"><label for="c-name">Name</label><input id="c-name" v-model="categoryForm.name" class="input" maxlength="80" required /></div>
        <label class="check span-2"><input v-model="categoryForm.active" type="checkbox" /> In use</label>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2"><button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = ''">Cancel</button><button class="btn" type="submit" :disabled="busy || !categoryForm.name.trim()">Save</button></div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'supplier'" :title="editing ? 'Edit supplier' : 'Add supplier'" :busy="busy" @close="dialog = ''">
      <form class="dialog-form" aria-label="Supplier" @submit.prevent="save">
        <div class="field span-2"><label for="s-name">Name</label><input id="s-name" v-model="supplierForm.name" class="input" maxlength="120" required /></div>
        <div class="field"><label for="s-phone">Phone</label><input id="s-phone" v-model="supplierForm.phone" class="input" maxlength="30" inputmode="tel" /></div>
        <div class="field"><label for="s-email">Email</label><input id="s-email" v-model="supplierForm.email" class="input" maxlength="120" type="email" /></div>
        <div class="field span-2"><label for="s-notes">Note (optional)</label><input id="s-notes" v-model="supplierForm.notes" class="input" maxlength="200" /></div>
        <label class="check span-2"><input v-model="supplierForm.active" type="checkbox" /> In use</label>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2"><button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = ''">Cancel</button><button class="btn" type="submit" :disabled="busy || !supplierForm.name.trim()">Save</button></div>
      </form>
    </AppDialog>
  </div>
</template>

<style scoped>
.tabs { display: flex; gap: 4px; overflow-x: auto; margin-bottom: 8px; border-bottom: 1px solid var(--border); }
.tab { appearance: none; background: none; border: 0; border-bottom: 2px solid transparent; padding: 8px 12px; margin-bottom: -1px; font: inherit; font-weight: 500; color: var(--muted-foreground); cursor: pointer; white-space: nowrap; }
.tab:hover { color: var(--foreground); }
.tab.active { color: var(--foreground); border-bottom-color: var(--foreground); }
.tab:focus-visible { outline: 2px solid var(--ring); outline-offset: -2px; border-radius: var(--radius-sm); }
.report-bar { display: flex; flex-wrap: wrap; align-items: end; gap: 12px; padding: 12px 16px; }
.report-bar label { display: grid; gap: 4px; font-size: 13px; }
.totals { display: flex; flex-wrap: wrap; gap: 24px; padding: 4px 16px 12px; }
.totals div { display: grid; gap: 2px; }
.pad { padding: 0 16px 8px; }
.in { color: var(--success, #15803d); }
.out { color: var(--destructive, #b91c1c); }
.off { opacity: .6; }
.check { display: flex; align-items: center; gap: 8px; }
</style>
