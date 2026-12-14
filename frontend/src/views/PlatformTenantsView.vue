<script setup lang="ts">
import { useRoute, useRouter } from 'vue-router'
import RowActions, { type Action } from '../components/RowActions.vue'
import AppDialog from '../components/AppDialog.vue'
import { notify } from '../ui'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { api, ApiError, formatTime, type TenantPage, type TenantSummary, type IssuedInvitation } from '../api'
import InvitationList from '../components/InvitationList.vue'
import InvitationDelivery from '../components/InvitationDelivery.vue'
import { canPlatform } from '../session'

const router = useRouter()
const route = useRoute()
const rows = ref<TenantSummary[]>([])
const error = ref('')
const showForm = ref(false)
const form = reactive({ slug: '', display_name: '', owner_email: '', owner_name: '' })
const issued = ref<IssuedInvitation | null>(null)
const revision = ref(0)
const busy = ref(false)
const recoverId = ref('')
const recovery = reactive({ email: '', display_name: '' })
const canManage = computed(() => canPlatform('platform.tenants.manage'))
// The tab lives in the address (?tab=invitations) so a refresh or a shared link keeps it.
const tab = computed<'orgs' | 'invitations'>(() => canManage.value && route.query.tab === 'invitations' ? 'invitations' : 'orgs')
function setTab(next: 'orgs' | 'invitations', focus = false) {
  void router.replace({ path: route.path, query: next === 'orgs' ? {} : { tab: next } })
  if (focus) void nextTick(() => document.getElementById(next === 'orgs' ? 'tab-orgs' : 'tab-invitations')?.focus())
}
const supportViews = computed(() =>
  ['platform.members.read', 'platform.audit.read', 'platform.transactions.read'].some(canPlatform),
)
// Names of every organisation loaded so far, so invitations for organisations on other pages still show a name.
const known = reactive<Record<string, string>>({})
const tenantNames = computed(() => known)
const total = ref(0)
const next = ref<string | null>(null)
const loading = ref(false)
const loadingMore = ref(false)
const search = ref('')
const statusFilter = ref('')
let generation = 0
let searchTimer: ReturnType<typeof setTimeout> | undefined

// The summary has no active-owner count. The recovery API decides eligibility.
function canAttemptRecovery(t: TenantSummary) { return t.status === 'pending_owner' || t.status === 'active' }
function actions(t: TenantSummary): Action[] {
  const result: Action[] = []
  if (supportViews.value) result.push({ key: 'support', label: 'Support view' })
  if (canManage.value && canAttemptRecovery(t)) result.push({ key: 'recover', label: 'Recover owner' })
  return result
}
function rowAction(t: TenantSummary, key: string) {
  if (busy.value) return
  if (key === 'support' && supportViews.value) void router.push('/platform/tenants/' + t.id)
  if (key === 'recover' && canManage.value && canAttemptRecovery(t)) {
    error.value = ''; issued.value = null; showForm.value = false
    Object.assign(recovery, { email: '', display_name: '' }); recoverId.value = t.id
  }
}
function closeDialog() { if (busy.value) return; showForm.value = false; issued.value = null; recoverId.value = ''; error.value = '' }
function query(cursor?: string | null) {
  const params = new URLSearchParams({ limit: '25' })
  if (search.value.trim()) params.set('q', search.value.trim())
  if (statusFilter.value) params.set('status', statusFilter.value)
  if (cursor) params.set('cursor', cursor)
  return '/platform/tenants?' + params.toString()
}
// Always the first page: a new search, a filter change, or a refresh after a change.
async function load() {
  const mine = ++generation
  loading.value = true
  error.value = ''
  try {
    const page = await api<TenantPage>('GET', query())
    if (mine !== generation) return
    rows.value = page.items
    total.value = page.total
    next.value = page.next_cursor
    for (const t of page.items) known[t.id] = t.display_name
  } catch (e) {
    if (mine === generation) error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    if (mine === generation) loading.value = false
  }
}
async function more() {
  if (!next.value || loadingMore.value || loading.value) return
  const mine = generation
  loadingMore.value = true
  try {
    const page = await api<TenantPage>('GET', query(next.value))
    if (mine !== generation) return
    const seen = new Set(rows.value.map(t => t.id))
    rows.value = [...rows.value, ...page.items.filter(t => !seen.has(t.id))]
    total.value = page.total
    next.value = page.next_cursor
    for (const t of page.items) known[t.id] = t.display_name
  } catch (e) {
    if (mine === generation) error.value = e instanceof ApiError ? e.message : String(e)
  } finally { loadingMore.value = false }
}
function clearFilters() { search.value = ''; statusFilter.value = '' }
watch(search, () => { if (searchTimer) clearTimeout(searchTimer); searchTimer = setTimeout(() => { void load() }, 300) })
watch(statusFilter, () => { void load() })
onBeforeUnmount(() => { if (searchTimer) clearTimeout(searchTimer); generation++ })

async function create() {
  error.value = ''
  busy.value = true
  try {
    issued.value = await api<IssuedInvitation>('POST', '/platform/tenant-invitations', { ...form })
    Object.assign(form, { slug: '', display_name: '', owner_email: '', owner_name: '' })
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
        <h1>ISP organisations</h1>
        <p class="muted">Platform administration. Every action here is audited as Stemic support.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" @click="showForm = true; issued = null; recoverId = ''; error = ''">New ISP</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <AppDialog v-if="showForm || issued || recoverId" :title="issued ? 'Invitation details' : recoverId ? 'Recover owner invitation' : 'New ISP'" :busy="busy" @close="closeDialog">
    <InvitationDelivery v-if="issued" :issued="issued" @dismiss="closeDialog" />
    <form v-else-if="showForm" class="dialog-form" aria-label="New ISP" @submit.prevent="create">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p class="muted hint">Creates the organisation and invites its first owner. Access begins only after the recipient accepts.</p>
      <div class="field"><label for="dn">ISP name</label><input id="dn" v-model="form.display_name" class="input" required /></div>
      <div class="field"><label for="sl">Slug</label><input id="sl" v-model="form.slug" class="input mono" placeholder="oxywifi" autocapitalize="none" required /></div>
      <div class="field"><label for="on">Owner name</label><input id="on" v-model="form.owner_name" class="input" required /></div>
      <div class="field"><label for="oe">Owner email</label><input id="oe" v-model="form.owner_email" class="input" type="email" required /></div>
      <div class="dialog-actions">
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Creating…' : 'Create and invite owner' }}</button>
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
      <button id="tab-orgs" class="tab" :class="{ active: tab === 'orgs' }" role="tab" type="button" :aria-selected="tab === 'orgs'" aria-controls="panel-orgs" :tabindex="tab === 'orgs' ? 0 : -1" @click="setTab('orgs')" @keydown.right.prevent="setTab('invitations', true)" @keydown.left.prevent="setTab('invitations', true)">ISP organisations<span v-if="!loading" class="count">{{ total.toLocaleString() }}</span></button>
      <button id="tab-invitations" class="tab" :class="{ active: tab === 'invitations' }" role="tab" type="button" :aria-selected="tab === 'invitations'" aria-controls="panel-invitations" :tabindex="tab === 'invitations' ? 0 : -1" @click="setTab('invitations')" @keydown.right.prevent="setTab('orgs', true)" @keydown.left.prevent="setTab('orgs', true)">Invitations</button>
    </div>
    <div v-if="tab === 'orgs'" id="panel-orgs" role="tabpanel" aria-labelledby="tab-orgs" class="panel">
      <div class="toolbar" role="search">
        <div class="field grow"><label for="t-search">Search</label><input id="t-search" v-model="search" class="input" type="search" maxlength="60" autocomplete="off" placeholder="Name or slug" /></div>
        <div class="field"><label for="t-status">Status</label>
          <select id="t-status" v-model="statusFilter" class="input">
            <option value="">All</option><option value="active">Active</option><option value="pending_owner">Awaiting owner</option><option value="paused">Paused</option><option value="closed">Closed</option>
          </select>
        </div>
      </div>
      <p class="muted summary" role="status" aria-live="polite">{{ loading ? 'Loading…' : total === 1 ? '1 organisation' : total.toLocaleString() + ' organisations' }}<template v-if="!loading && rows.length < total"> · showing {{ rows.length.toLocaleString() }}</template></p>
      <div class="card card-flush">
        <div class="table-wrap">
          <table>
            <thead><tr><th>ISP</th><th>Status</th><th class="num">Staff</th><th>Created</th><th>Actions</th></tr></thead>
            <tbody>
              <tr v-for="t in rows" :key="t.id">
                <td><div class="cell-primary">{{ t.display_name }}</div><div class="cell-secondary mono">{{ t.slug }}</div></td>
                <td><span class="badge" :class="t.status === 'active' ? 'badge-success' : 'badge-warning'">{{ t.status === 'pending_owner' || (t.status === 'active' && t.members === 0) ? 'Awaiting owner' : t.status }}</span></td>
                <td class="num">{{ t.members }}</td>
                <td class="muted">{{ formatTime(t.created_at) }}</td>
                <td class="actions">
                  <RowActions :actions="actions(t)" :label="'Actions for ' + t.display_name" :disabled="busy" @select="rowAction(t, $event)" />
                </td>
              </tr>
            </tbody>
          </table>
          <p v-if="!loading && rows.length === 0" class="empty">{{ search.trim() || statusFilter ? 'No organisations match.' : 'No ISPs yet.' }} <button v-if="search.trim() || statusFilter" class="btn btn-ghost btn-sm" type="button" @click="clearFilters">Clear filters</button></p>
        </div>
        <div v-if="next" class="more"><button class="btn btn-outline" type="button" :disabled="loadingMore || loading" @click="more">{{ loadingMore ? 'Loading…' : 'Load more' }}</button></div>
      </div>
    </div>
    <div v-else id="panel-invitations" role="tabpanel" aria-labelledby="tab-invitations" class="panel">
      <InvitationList v-if="canManage" path="/platform/tenant-invitations" :revision="revision" :tenant-names="tenantNames" @changed="load" />
    </div>
  </div>
</template>

<style scoped>
.toolbar { display:flex; gap:12px; flex-wrap:wrap; align-items:flex-end; margin-bottom:8px; }
.toolbar .grow { flex:1 1 240px; }
.summary { margin:0 0 8px; }
.more { display:flex; justify-content:center; padding:12px; border-top:1px solid var(--border); }

.tabs { display:flex; gap:4px; border-bottom:1px solid var(--border); margin:0 0 6px; overflow-x:auto; overflow-y:hidden; scrollbar-width:none; }
.tab { appearance:none; background:none; border:0; border-bottom:2px solid transparent; padding:8px 12px; margin-bottom:-1px; font:inherit; font-weight:500; color:var(--muted-foreground); cursor:pointer; display:inline-flex; gap:8px; align-items:center; white-space:nowrap; }
.tab:hover { color:var(--foreground); }
.tab.active { color:var(--foreground); border-bottom-color:var(--foreground); }
.tab:focus-visible { outline:2px solid var(--ring); outline-offset:-2px; border-radius:var(--radius-sm); }
.count { font-size:.75rem; padding:1px 8px; border-radius:999px; background:var(--secondary); color:var(--secondary-foreground); }
</style>
