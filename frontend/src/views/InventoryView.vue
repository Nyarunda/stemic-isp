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
const items = ref<Item[]>([])
const categories = ref<Category[]>([])
const suppliers = ref<Supplier[]>([])
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const canManage = computed(() => can('inventory.manage'))
const tab = ref<'items' | 'categories' | 'suppliers'>('items')
const dialog = ref<'' | 'item' | 'category' | 'supplier'>('')
const editing = ref<string | null>(null)

const itemForm = reactive({ name: '', sku: '', unit: 'pcs', category_id: '', supplier_id: '', reorder_level: 0, notes: '', active: true })
const categoryForm = reactive({ name: '', active: true })
const supplierForm = reactive({ name: '', phone: '', email: '', notes: '', active: true })
const activeCategories = computed(() => categories.value.filter((c) => c.active))
const activeSuppliers = computed(() => suppliers.value.filter((s) => s.active))

async function load() {
  loading.value = true
  try {
    ;[items.value, categories.value, suppliers.value] = await Promise.all([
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
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Inventory</h1>
        <p class="muted">What you keep in stock, where it comes from and how it is grouped. Items are switched off, never deleted, so history keeps its names.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" @click="open(tab === 'items' ? 'item' : tab === 'categories' ? 'category' : 'supplier')">
        {{ tab === 'items' ? 'Add item' : tab === 'categories' ? 'Add category' : 'Add supplier' }}
      </button>
    </div>
    <div class="tabs" role="tablist">
      <button v-for="t in (['items', 'categories', 'suppliers'] as const)" :key="t" class="tab" :class="{ active: tab === t }" role="tab" :aria-selected="tab === t" type="button" @click="tab = t">
        {{ t === 'items' ? 'Items' : t === 'categories' ? 'Categories' : 'Suppliers' }}
      </button>
    </div>

    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="tab === 'items' && items.length">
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
        <Empty v-else :loading="loading" :text="tab === 'items' ? 'No items yet.' : tab === 'categories' ? 'No categories yet.' : 'No suppliers yet.'" />
      </div>
    </div>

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
.check { display: flex; align-items: center; gap: 8px; }
</style>
