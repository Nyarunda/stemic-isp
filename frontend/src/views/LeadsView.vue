<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { api } from '../api'
import AppDialog from '../components/AppDialog.vue'
import Empty from '../components/Empty.vue'
import { notify } from '../ui'
import { can } from '../session'

// People who asked about service and are not customers yet. Follow up, then mark the outcome.
type Lead = {
  id: string; name: string; phone: string; area: string; interest: string; source: string
  status: string; follow_up_on: string | null; note: string; created_at: string
}
const statusLabel: Record<string, string> = { new: 'New', contacted: 'Contacted', visit_booked: 'Visit booked', won: 'Won', lost: 'Lost' }
const sourceLabel: Record<string, string> = { walk_in: 'Walk-in', referral: 'Referral', call: 'Phone call', social: 'Social media', other: 'Other' }
const rows = ref<Lead[]>([])
const loading = ref(true)
const filter = ref('open')
const canManage = computed(() => can('customers.manage'))
const shown = computed(() => rows.value.filter((l) =>
  filter.value === 'all' ? true : filter.value === 'open' ? !['won', 'lost'].includes(l.status) : l.status === filter.value))
const today = new Date().toISOString().slice(0, 10)
const overdue = (l: Lead) => !!l.follow_up_on && l.follow_up_on < today && !['won', 'lost'].includes(l.status)

const dialog = ref<'add' | 'edit' | null>(null)
const busy = ref(false)
const error = ref('')
const editing = ref<Lead | null>(null)
const form = reactive({ name: '', phone: '', area: '', interest: '', source: 'walk_in', follow_up_on: '', note: '', status: 'new' })

async function load() {
  loading.value = true
  try { rows.value = await api<Lead[]>('GET', '/leads') } catch { rows.value = [] } finally { loading.value = false }
}
function openAdd() {
  Object.assign(form, { name: '', phone: '', area: '', interest: '', source: 'walk_in', follow_up_on: '', note: '', status: 'new' })
  error.value = ''
  dialog.value = 'add'
}
function openEdit(l: Lead) {
  editing.value = l
  Object.assign(form, { status: l.status, follow_up_on: l.follow_up_on ?? '', note: l.note })
  error.value = ''
  dialog.value = 'edit'
}
function close() { if (!busy.value) { dialog.value = null; editing.value = null } }
function message(e: unknown) { return e instanceof Error ? e.message : '' }

async function add() {
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/leads', {
      name: form.name, phone: form.phone, area: form.area, interest: form.interest,
      source: form.source, follow_up_on: form.follow_up_on || null, note: form.note,
    })
    notify('success', 'created')
    dialog.value = null
    await load()
  } catch (e) { error.value = message(e) } finally { busy.value = false }
}
async function save() {
  if (!editing.value) return
  busy.value = true
  error.value = ''
  try {
    await api('PUT', `/leads/${editing.value.id}`, { status: form.status, follow_up_on: form.follow_up_on || null, note: form.note })
    notify('success', 'saved')
    close()
    await load()
  } catch (e) { error.value = message(e) } finally { busy.value = false }
}
onMounted(load)
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Leads</h1>
        <p class="description">People who asked about service. Note them, follow up by the date you set, and mark how it ended. Marking a lead won does not create a customer; add the customer from Customers.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" @click="openAdd">Add lead</button>
    </div>
    <div class="filters">
      <select v-model="filter" class="input" aria-label="Show">
        <option value="open">Open</option><option value="all">All</option>
        <option v-for="(label, key) in statusLabel" :key="key" :value="key">{{ label }}</option>
      </select>
    </div>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="shown.length">
          <thead><tr><th>Name</th><th>Phone</th><th>Area</th><th>Interest</th><th>From</th><th>Follow up</th><th>Status</th><th v-if="canManage"><span class="sr-only">Edit</span></th></tr></thead>
          <tbody>
            <tr v-for="l in shown" :key="l.id">
              <td><div class="cell-primary">{{ l.name }}</div><div v-if="l.note" class="cell-secondary">{{ l.note }}</div></td>
              <td class="mono">{{ l.phone }}</td>
              <td>{{ l.area || '—' }}</td>
              <td>{{ l.interest || '—' }}</td>
              <td>{{ sourceLabel[l.source] ?? l.source }}</td>
              <td><span :class="{ 'error-text': overdue(l) }">{{ l.follow_up_on ?? '—' }}</span></td>
              <td><span class="badge" :class="l.status === 'won' ? 'badge-success' : l.status === 'lost' ? 'badge-outline' : 'badge-warning'">{{ statusLabel[l.status] ?? l.status }}</span></td>
              <td v-if="canManage"><button class="btn btn-outline btn-sm" type="button" @click="openEdit(l)">Update</button></td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" text="No leads here." />
      </div>
    </div>

    <AppDialog v-if="dialog === 'add'" title="Add lead" :busy="busy" @close="close">
      <form class="dialog-form" @submit.prevent="add">
        <div class="field"><label for="l-name">Name</label><input id="l-name" v-model="form.name" class="input" maxlength="100" required /></div>
        <div class="field"><label for="l-phone">Phone</label><input id="l-phone" v-model="form.phone" class="input" inputmode="tel" required /></div>
        <div class="field"><label for="l-area">Area</label><input id="l-area" v-model="form.area" class="input" maxlength="100" /></div>
        <div class="field"><label for="l-int">Interested in</label><input id="l-int" v-model="form.interest" class="input" maxlength="100" /></div>
        <div class="field"><label for="l-src">Came from</label>
          <select id="l-src" v-model="form.source" class="input"><option v-for="(label, key) in sourceLabel" :key="key" :value="key">{{ label }}</option></select></div>
        <div class="field"><label for="l-fu">Follow up on</label><input id="l-fu" v-model="form.follow_up_on" class="input" type="date" /></div>
        <div class="field span-2"><label for="l-note">Note</label><input id="l-note" v-model="form.note" class="input" maxlength="300" /></div>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Add lead' }}</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'edit' && editing" :title="`Update ${editing.name}`" :busy="busy" @close="close">
      <form class="dialog-form" @submit.prevent="save">
        <div class="field"><label for="e-status">Status</label>
          <select id="e-status" v-model="form.status" class="input"><option v-for="(label, key) in statusLabel" :key="key" :value="key">{{ label }}</option></select></div>
        <div class="field"><label for="e-fu">Follow up on</label><input id="e-fu" v-model="form.follow_up_on" class="input" type="date" /></div>
        <div class="field span-2"><label for="e-note">Note</label><input id="e-note" v-model="form.note" class="input" maxlength="300" /></div>
        <p v-if="error" class="error-text span-2" role="alert">{{ error }}</p>
        <div class="dialog-actions span-2">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>
