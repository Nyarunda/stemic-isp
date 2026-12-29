<script setup lang="ts">
import { useRoute, useRouter } from 'vue-router'
import RowActions, { type Action } from '../components/RowActions.vue'
import AppDialog from '../components/AppDialog.vue'
import { notify } from '../ui'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { api, ApiError, formatTime, type TenantPage, type TenantSummary, type IssuedInvitation } from '../api'
import InvitationList from '../components/InvitationList.vue'
import InvitationDelivery from '../components/InvitationDelivery.vue'
import ListPager from '../components/ListPager.vue'
import { canPlatform } from '../session'

const router = useRouter()
const route = useRoute()
const rows = ref<TenantSummary[]>([])
const error = ref('')
const showForm = ref(false)
const form = reactive({ slug: '', display_name: '', owner_email: '', owner_name: '', contact_phone: '' })
const contactId = ref('')
const contactPhone = ref('')
const issued = ref<IssuedInvitation | null>(null)
const revision = ref(0)
const busy = ref(false)
const recoverId = ref('')
const recovery = reactive({ email: '', display_name: '' })
const canManage = computed(() => canPlatform('platform.tenants.manage'))
const tab = computed<'orgs' | 'invitations'>(() => canManage.value && route.query.tab === 'invitations' ? 'invitations' : 'orgs')
function setTab(next: 'orgs' | 'invitations', focus = false) {
  void router.replace({ path: route.path, query: next === 'orgs' ? {} : { tab: next } })
  if (focus) void nextTick(() => document.getElementById(next === 'orgs' ? 'tab-orgs' : 'tab-invitations')?.focus())
}
const supportViews = computed(() =>
  ['platform.members.read', 'platform.audit.read', 'platform.transactions.read'].some(canPlatform),
)
const known = reactive<Record<string, string>>({})
const tenantNames = computed(() => known)
const total = ref(0)
const next = ref<string | null>(null)
const pageSize = ref(25)
const pageIndex = ref(0)
// The cursor that opens each page we have visited, so Previous can go back.
const cursors: (string | null)[] = [null]
const loading = ref(false)
const search = ref('')
const statusFilter = ref('')
let generation = 0
let searchTimer: ReturnType<typeof setTimeout> | undefined

function initials(name: string) {
  const parts = name.trim().split(/\s+/).slice(0, 2)
  return parts.map(p => p[0] ?? '').join('').toUpperCase() || '?'
}
function statusLabel(t: TenantSummary) {
  if (t.status === 'pending_owner' || (t.status === 'active' && t.members === 0)) return 'Awaiting owner'
  if (t.status === 'active') return 'Active'
  if (t.status === 'paused') return 'Paused'
  if (t.status === 'closed') return 'Closed'
  return t.status
}
function statusClass(t: TenantSummary) {
  const label = statusLabel(t)
  if (label === 'Active') return 'badge-success'
  if (label === 'Closed') return 'badge-outline'
  return 'badge-warning'
}
function canAttemptRecovery(t: TenantSummary) { return t.status === 'pending_owner' || t.status === 'active' }
function actions(t: TenantSummary): Action[] {
  const result: Action[] = []
  if (supportViews.value) result.push({ key: 'support', label: 'Support view' })
  if (canManage.value) result.push({ key: 'contact', label: 'Edit mobile number' })
  if (canManage.value && canAttemptRecovery(t)) result.push({ key: 'recover', label: 'Recover owner' })
  return result
}
function rowAction(t: TenantSummary, key: string) {
  if (busy.value) return
  if (key === 'support' && supportViews.value) void router.push('/platform/tenants/' + t.id)
  if (key === 'contact' && canManage.value) {
    error.value = ''; issued.value = null; showForm.value = false; recoverId.value = ''
    contactPhone.value = t.contact_phone ?? ''; contactId.value = t.id
  }
  if (key === 'recover' && canManage.value && canAttemptRecovery(t)) {
    error.value = ''; issued.value = null; showForm.value = false
    Object.assign(recovery, { email: '', display_name: '' }); recoverId.value = t.id
  }
}
function closeDialog() { if (busy.value) return; showForm.value = false; issued.value = null; recoverId.value = ''; contactId.value = ''; error.value = '' }
function query(cursor?: string | null) {
  const params = new URLSearchParams({ limit: String(pageSize.value) })
  if (search.value.trim()) params.set('q', search.value.trim())
  if (statusFilter.value) params.set('status', statusFilter.value)
  if (cursor) params.set('cursor', cursor)
  return '/platform/tenants?' + params.toString()
}
async function fetchPage(index: number) {
  const mine = ++generation
  loading.value = true
  error.value = ''
  try {
    const page = await api<TenantPage>('GET', query(cursors[index]))
    if (mine !== generation) return
    rows.value = page.items
    total.value = page.total
    next.value = page.next_cursor
    pageIndex.value = index
    cursors.length = index + 1
    if (page.next_cursor) cursors.push(page.next_cursor)
    for (const t of page.items) known[t.id] = t.display_name
  } catch (e) {
    if (mine === generation) error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    if (mine === generation) loading.value = false
  }
}
// Search, filter and page-size changes, and refreshes after a change, start from the first page.
function load() { cursors.length = 1; return fetchPage(0) }
const nextPage = () => { if (next.value) void fetchPage(pageIndex.value + 1) }
const prevPage = () => { if (pageIndex.value > 0) void fetchPage(pageIndex.value - 1) }
function setSize(n: number) { pageSize.value = n; void load() }
function clearFilters() { search.value = ''; statusFilter.value = '' }
watch(search, () => { if (searchTimer) clearTimeout(searchTimer); searchTimer = setTimeout(() => { void load() }, 300) })
watch(statusFilter, () => { void load() })
onBeforeUnmount(() => { if (searchTimer) clearTimeout(searchTimer); generation++ })

async function create() {
  error.value = ''
  busy.value = true
  try {
    issued.value = await api<IssuedInvitation>('POST', '/platform/tenant-invitations', { ...form })
    Object.assign(form, { slug: '', display_name: '', owner_email: '', owner_name: '', contact_phone: '' })
    showForm.value = false
    notify('success','invited')
    revision.value++
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function saveContact() {
  if (!contactId.value || busy.value) return
  busy.value = true
  error.value = ''
  try {
    await api('PATCH', '/platform/tenants/' + contactId.value + '/contact', { contact_phone: contactPhone.value })
    contactId.value = ''
    notify('success', 'saved')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function recover() {
  if (!recoverId.value || busy.value) return
  busy.value = true
  error.value = ''
  try {
    issued.value = await api<IssuedInvitation>('POST', '/platform/tenants/' + recoverId.value + '/owner-invitation', { ...recovery })
    recoverId.value = ''
    notify('success','invited')
    Object.assign(recovery, { email: '', display_name: '' })
    revision.value++
    await load()
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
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
        <h1>ISP Customers</h1>
        <p class="description">Platform administration. Every action here is audited as Stemic support.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" @click="showForm = true; issued = null; recoverId = ''; error = ''">New ISP</button>
    </div>

    <AppDialog v-if="showForm || issued || recoverId || contactId" :title="issued ? 'Invitation details' : recoverId ? 'Recover owner invitation' : contactId ? 'Edit mobile number' : 'New ISP'" :busy="busy" @close="closeDialog">
    <InvitationDelivery v-if="issued" :issued="issued" @dismiss="closeDialog" />
    <form v-else-if="showForm" class="dialog-form" aria-label="New ISP" @submit.prevent="create">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="muted hint">Creates the organisation and invites its first owner. Access begins only after the recipient accepts.</p>
      <div class="field"><label for="dn">ISP name</label><input id="dn" v-model="form.display_name" class="input" required /></div>
      <div class="field"><label for="sl">Slug</label><input id="sl" v-model="form.slug" class="input mono" placeholder="oxywifi" autocapitalize="none" required /></div>
      <div class="field"><label for="on">Owner name</label><input id="on" v-model="form.owner_name" class="input" required /></div>
      <div class="field"><label for="oe">Owner email</label><input id="oe" v-model="form.owner_email" class="input" type="email" required /></div>
      <div class="field"><label for="cp">Mobile number (optional)</label><input id="cp" v-model="form.contact_phone" class="input mono" type="tel" inputmode="tel" placeholder="0712 345 678" autocomplete="off" /></div>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Creating…' : 'Create and invite owner' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialog">Cancel</button>
      </div>
    </form>
    <form v-else-if="contactId" class="dialog-form" aria-label="Edit mobile number" @submit.prevent="saveContact">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="muted hint">The ISP's contact mobile number. Leave empty to clear it.</p>
      <div class="field"><label for="cp2">Mobile number</label><input id="cp2" v-model="contactPhone" class="input mono" type="tel" inputmode="tel" placeholder="0712 345 678" autocomplete="off" /></div>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialog">Cancel</button>
      </div>
    </form>
    <form v-else-if="recoverId" class="dialog-form" aria-label="Recover owner" @submit.prevent="recover">
      <p class="muted hint">Recover owner for {{ tenantNames[recoverId] }}. Revoke any previous pending owner invitation first, or use Resend to keep its recipient.</p>
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="field"><label for="recover-name">Owner name</label><input id="recover-name" v-model="recovery.display_name" class="input" required /></div>
      <div class="field"><label for="recover-email">Owner email</label><input id="recover-email" v-model="recovery.email" class="input" type="email" required /></div>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Sending…' : 'Send replacement invitation' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="closeDialog">Cancel</button>
      </div>
    </form>
    </AppDialog>

    <div v-if="canManage" class="tabs" role="tablist" aria-label="Platform administration sections">
      <button id="tab-orgs" class="tab" :class="{ active: tab === 'orgs' }" role="tab" type="button" :aria-selected="tab === 'orgs'" aria-controls="panel-orgs" :tabindex="tab === 'orgs' ? 0 : -1" @click="setTab('orgs')" @keydown.right.prevent="setTab('invitations', true)" @keydown.left.prevent="setTab('invitations', true)">Customers<span v-if="!loading" class="count">{{ total.toLocaleString() }}</span></button>
      <button id="tab-invitations" class="tab" :class="{ active: tab === 'invitations' }" role="tab" type="button" :aria-selected="tab === 'invitations'" aria-controls="panel-invitations" :tabindex="tab === 'invitations' ? 0 : -1" @click="setTab('invitations')" @keydown.right.prevent="setTab('orgs', true)" @keydown.left.prevent="setTab('orgs', true)">Invitations</button>
    </div>

    <div v-if="tab === 'orgs'" id="panel-orgs" role="tabpanel" aria-labelledby="tab-orgs" class="panel">
      <div class="toolbar" role="search">
        <label class="search">
          <span class="sr">Search</span>
          <input id="t-search" v-model="search" class="input" type="search" maxlength="60" autocomplete="off" placeholder="Search name, account or mobile" />
        </label>
        <label class="filter">
          Status
          <select id="t-status" v-model="statusFilter" class="input">
            <option value="">All</option>
            <option value="active">Active</option>
            <option value="pending_owner">Awaiting owner</option>
            <option value="paused">Paused</option>
            <option value="closed">Closed</option>
          </select>
        </label>
        <button v-if="search.trim() || statusFilter" class="btn btn-ghost btn-sm" type="button" @click="clearFilters">Clear</button>
        <span class="meta">{{ loading ? 'Loading…' : total.toLocaleString() + ' total' }}</span>
      </div>

      <div class="card card-flush">
        <div class="table-wrap">
          <table>
            <thead><tr><th>ISP</th><th>Account no</th><th>Mobile</th><th>Status</th><th class="num">Staff</th><th>Created</th><th>Actions</th></tr></thead>
            <tbody>
              <tr v-for="t in rows" :key="t.id">
                <td>
                  <div class="who">
                    <span class="avatar" aria-hidden="true">{{ initials(t.display_name) }}</span>
                    <span>
                      <span class="cell-primary">{{ t.display_name }}</span>
                      <span class="cell-secondary mono">{{ t.slug }}</span>
                    </span>
                  </div>
                </td>
                <td class="mono">{{ t.account_no }}</td>
                <td class="mono">{{ t.contact_phone ?? '—' }}</td>
                <td><span class="badge" :class="statusClass(t)">{{ statusLabel(t) }}</span></td>
                <td class="num">{{ t.members }}</td>
                <td class="muted">{{ formatTime(t.created_at) }}</td>
                <td class="actions">
                  <RowActions :actions="actions(t)" :label="'Actions for ' + t.display_name" :disabled="busy" @select="rowAction(t, $event)" />
                </td>
              </tr>
            </tbody>
          </table>
          <p v-if="!loading && rows.length === 0" class="empty">{{ search.trim() || statusFilter ? 'No organisations match.' : 'No ISPs yet.' }}</p>
        </div>
        <ListPager :total="total" :page="pageIndex" :page-size="pageSize" :has-next="!!next" :loading="loading" @prev="prevPage" @next="nextPage" @size="setSize" />
      </div>
    </div>
    <div v-else id="panel-invitations" role="tabpanel" aria-labelledby="tab-invitations" class="panel">
      <InvitationList v-if="canManage" path="/platform/tenant-invitations" :revision="revision" :tenant-names="tenantNames" @changed="load" />
    </div>
  </div>
</template>

<style scoped>
.toolbar { display:flex; gap:10px; flex-wrap:wrap; align-items:center; }
.search { flex:1 1 220px; min-width:0; }
.search .input { width:100%; }
.filter { display:flex; align-items:center; gap:6px; color:var(--muted-foreground); font-size:13px; }
.filter .input { width:auto; min-width:140px; }
.meta { margin-left:auto; color:var(--muted-foreground); font-size:13px; }
.sr { position:absolute; width:1px; height:1px; overflow:hidden; clip:rect(0 0 0 0); }
.who { display:flex; align-items:center; gap:10px; }
.who .cell-primary, .who .cell-secondary { display:block; }
.avatar {
  display:grid; place-items:center; width:32px; height:32px; flex:none;
  border-radius:999px; background:var(--muted); color:var(--foreground);
  font-size:12px; font-weight:500; letter-spacing:.02em;
}
.tabs { display:flex; gap:4px; border-bottom:1px solid var(--border); margin:0 0 2px; overflow-x:auto; overflow-y:hidden; scrollbar-width:none; }
.tab { appearance:none; background:none; border:0; border-bottom:2px solid transparent; padding:8px 12px; margin-bottom:-1px; font:inherit; font-weight:500; color:var(--muted-foreground); cursor:pointer; display:inline-flex; gap:8px; align-items:center; white-space:nowrap; }
.tab:hover { color:var(--foreground); }
.tab.active { color:var(--foreground); border-bottom-color:var(--foreground); }
.tab:focus-visible { outline:2px solid var(--ring); outline-offset:-2px; border-radius:var(--radius-sm); }
.count { font-size:.75rem; padding:1px 8px; border-radius:999px; background:var(--secondary); color:var(--secondary-foreground); }
@media (max-width:600px) { .meta { margin-left:0; } }
</style>
