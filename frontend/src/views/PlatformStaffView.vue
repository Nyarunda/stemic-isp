<script setup lang="ts">
import Empty from '../components/Empty.vue'
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import AppDialog from '../components/AppDialog.vue'
import ListPager from '../components/ListPager.vue'
import RowActions, { type Action } from '../components/RowActions.vue'
import { api, ApiError, formatTime, type PlatformPermissionInfo, type StaffCredentials, type StaffMember } from '../api'
import { canPlatform, session } from '../session'
import { notify } from '../ui'

const staff = ref<StaffMember[]>([])
const catalogue = ref<PlatformPermissionInfo[]>([])
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const search = ref('')
const statusFilter = ref('')
type Dialog = 'create' | 'permissions' | 'confirm' | 'handover' | 'view' | null
const dialog = ref<Dialog>(null)
const target = ref<StaffMember | null>(null)
const confirmKind = ref<'suspend' | 'reactivate' | 'reset'>('suspend')
const form = reactive({ username: '', display_name: '', temporary_password: '', permissions: [] as string[] })
const editPermissions = ref<string[]>([])
const handover = ref<StaffCredentials | null>(null)
let alive = true
onBeforeUnmount(() => { alive = false })

// Only permissions you hold can be granted (the server enforces this too).
const grantable = computed(() => catalogue.value.filter((p) => canPlatform(p.key)))
const label = (key: string) => key.replace(/^platform\./, '').replace('.', ' ').replace('_', ' ')
const canManage = computed(() => canPlatform('platform.staff.manage'))
const shown = computed(() => {
  const needle = search.value.trim().toLowerCase()
  return staff.value.filter((m) =>
    (!statusFilter.value || m.status === statusFilter.value) &&
    (!needle || [m.display_name, m.username ?? '', m.email ?? '', m.phone ?? ''].some((v) => v.toLowerCase().includes(needle))))
})
const pageIndex = ref(0)
const pageSize = ref(10)
const pageRows = computed(() => shown.value.slice(pageIndex.value * pageSize.value, (pageIndex.value + 1) * pageSize.value))
watch([search, statusFilter], () => { pageIndex.value = 0 })
function setSize(n: number) { pageSize.value = n; pageIndex.value = 0 }
const initials = (name: string) => name.trim().split(/\s+/).slice(0, 2).map((p) => p[0] ?? '').join('').toUpperCase() || '?'
const confirmText = computed(() => {
  const name = target.value?.display_name ?? ''
  if (confirmKind.value === 'suspend') return { title: 'Suspend staff member', body: `${name} will be signed out and unable to sign in until you reactivate them.`, button: 'Suspend' }
  if (confirmKind.value === 'reactivate') return { title: 'Reactivate staff member', body: `${name} will be able to sign in again.`, button: 'Reactivate' }
  return { title: 'Reset password', body: `${name}'s current password stops working. They must choose a new one at next sign-in.`, button: 'Reset password' }
})

function actions(m: StaffMember): Action[] {
  const view: Action = { key: 'view', label: 'View details', icon: 'view', short: 'View' }
  if (m.id === session.me?.user_id || !canManage.value) return [view]
  return [
    view,
    { key: 'permissions', label: 'Edit permissions', icon: 'shield', short: 'Access' },
    { key: 'reset', label: 'Reset password', icon: 'reset', short: 'Reset' },
    m.status === 'active' ? { key: 'suspend', label: 'Suspend', destructive: true, icon: 'ban', short: 'Suspend' } : { key: 'reactivate', label: 'Reactivate', icon: 'play', short: 'Resume' },
  ]
}
function rowAction(m: StaffMember, key: string) {
  if (key === 'view') { target.value = m; dialog.value = 'view'; return }
  if (busy.value || m.id === session.me?.user_id || !canManage.value) return
  error.value = ''
  target.value = m
  if (key === 'permissions') { editPermissions.value = [...m.permissions]; dialog.value = 'permissions' }
  else if (key === 'suspend' || key === 'reactivate' || key === 'reset') { confirmKind.value = key; dialog.value = 'confirm' }
}
function close() {
  if (busy.value) return
  dialog.value = null; target.value = null; error.value = ''
  // Never leave a temporary password in memory after the dialog is dismissed.
  handover.value = null
}
function fail(e: unknown) {
  if (!alive) return
  if (e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 429) error.value = e.message
  else if (!(e instanceof ApiError)) notify('error', 'unreachable')
}
async function load() {
  loading.value = true
  try {
    ;[staff.value, catalogue.value] = await Promise.all([
      api<StaffMember[]>('GET', '/platform/staff'),
      api<PlatformPermissionInfo[]>('GET', '/platform/permissions'),
    ])
  } catch (e) { fail(e) } finally { if (alive) loading.value = false }
}
function openCreate() {
  Object.assign(form, { username: '', display_name: '', temporary_password: '', permissions: [] })
  error.value = ''; dialog.value = 'create'
}
async function run(work: () => Promise<void>) {
  if (busy.value) return
  busy.value = true; error.value = ''
  try { await work() } catch (e) { fail(e) } finally { busy.value = false }
}
const create = () => run(async () => {
  const created = await api<StaffCredentials>('POST', '/platform/staff', { ...form, temporary_password: form.temporary_password || undefined })
  Object.assign(form, { username: '', display_name: '', temporary_password: '', permissions: [] })
  handover.value = created; dialog.value = 'handover'
  notify('success', 'staffCreated')
  await load()
})
const savePermissions = () => run(async () => {
  if (!target.value) return
  await api<StaffMember>('PATCH', `/platform/staff/${target.value.id}`, { permissions: editPermissions.value })
  notify('success', 'permissionsSaved')
  dialog.value = null; target.value = null
  await load()
})
const confirm = () => run(async () => {
  const member = target.value
  if (!member) return
  if (confirmKind.value === 'reset') {
    handover.value = await api<StaffCredentials>('POST', `/platform/staff/${member.id}/reset-password`, {})
    dialog.value = 'handover'
    notify('success', 'passwordReset')
  } else {
    const status = confirmKind.value === 'suspend' ? 'disabled' : 'active'
    await api<StaffMember>('PATCH', `/platform/staff/${member.id}`, { status })
    notify('success', status === 'disabled' ? 'staffSuspended' : 'staffReactivated')
    dialog.value = null; target.value = null
  }
  await load()
})
onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Support team</h1>
        <p class="muted">Your staff sign in with the username you give them and choose their own password on first sign-in. Grant each person only what they need.</p>
      </div>
      <button v-if="canManage" class="btn" type="button" @click="openCreate">Add staff member</button>
    </div>
    <p v-if="error && !dialog" class="error-text" role="alert">{{ error }}</p>

    <div class="toolbar" role="search">
      <div class="field grow"><label for="st-search">Search</label><input id="st-search" v-model="search" class="input" type="search" maxlength="60" autocomplete="off" placeholder="Name, username or mobile" /></div>
      <div class="field"><label for="st-status">Status</label>
        <select id="st-status" v-model="statusFilter" class="input"><option value="">All</option><option value="active">Active</option><option value="disabled">Suspended</option></select>
      </div>
    </div>
    <p class="muted summary" role="status" aria-live="polite">{{ loading ? 'Loading…' : shown.length === 1 ? '1 staff member' : shown.length + ' staff members' }}</p>

    <div class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Staff member</th><th>Mobile</th><th>Password</th><th>Permissions</th><th>Status</th><th>Created</th><th>Actions</th></tr></thead>
          <tbody>
            <tr v-for="m in pageRows" :key="m.id">
              <td>
                <div class="who">
                  <span class="avatar" aria-hidden="true">{{ initials(m.display_name) }}</span>
                  <span>
                    <span class="cell-primary">{{ m.display_name }}<span v-if="m.id === session.me?.user_id" class="muted"> (you)</span></span>
                    <span class="cell-secondary mono">{{ m.username ?? m.email }}</span>
                  </span>
                </div>
              </td>
              <td class="mono">{{ m.phone ?? '—' }}</td>
              <td>
                <span class="badge" :class="m.must_change_password ? 'badge-warning' : 'badge-success'">{{ m.must_change_password ? 'Temporary' : 'Set' }}</span>
                <div class="cell-secondary">{{ m.must_change_password ? 'Must change at first sign-in' : 'Changed ' + formatTime(m.password_changed_at) }}</div>
              </td>
              <td>
                <span v-for="key in m.permissions" :key="key" class="badge badge-outline">{{ label(key) }}</span>
                <span v-if="m.permissions.length === 0" class="muted">None</span>
              </td>
              <td>
                <span class="badge" :class="m.status === 'active' ? 'badge-success' : 'badge-destructive'">{{ m.status === 'disabled' ? 'suspended' : m.status }}</span>
                <div v-if="m.must_change_password" class="cell-secondary">Awaiting first sign-in</div>
                <div v-else-if="!m.mfa_enabled" class="cell-secondary">Two-step not set up</div>
              </td>
              <td class="muted">{{ formatTime(m.created_at) }}</td>
              <td class="actions"><RowActions :actions="actions(m)" :label="'Actions for ' + m.display_name" :disabled="busy" @select="rowAction(m, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="loading || shown.length === 0" :loading="loading" :text="search.trim() || statusFilter ? 'No staff match.' : 'No staff yet.'" />
      </div>
      <ListPager :total="shown.length" :page="pageIndex" :page-size="pageSize" :has-next="(pageIndex + 1) * pageSize < shown.length" :loading="loading" @prev="pageIndex--" @next="pageIndex++" @size="setSize" />
    </div>

    <AppDialog v-if="dialog === 'create'" title="Add staff member" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="New staff member" @submit.prevent="create">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="sn">Name</label><input id="sn" v-model="form.display_name" class="input" required /></div>
        <div class="field"><label for="su">Username</label><input id="su" v-model="form.username" class="input mono" placeholder="jane.support" autocapitalize="none" autocomplete="off" required /></div>
        <div class="field span-2"><label for="sp">Temporary password (optional)</label><input id="sp" v-model="form.temporary_password" class="input" type="text" autocomplete="off" placeholder="Leave empty to generate one" /><p class="hint">They must change it at first sign-in.</p></div>
        <fieldset class="perm-box">
          <legend>Permissions</legend>
          <label v-for="p in grantable" :key="p.key" class="perm">
            <input v-model="form.permissions" type="checkbox" :value="p.key" />
            <span><strong>{{ label(p.key) }}</strong><br /><span class="cell-secondary">{{ p.description }}</span></span>
          </label>
        </fieldset>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Creating…' : 'Create staff member' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'permissions' && target" :title="'Permissions for ' + target.display_name" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="Edit permissions" @submit.prevent="savePermissions">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <fieldset class="perm-box">
          <legend>Permissions</legend>
          <label v-for="p in grantable" :key="p.key" class="perm">
            <input v-model="editPermissions" type="checkbox" :value="p.key" />
            <span><strong>{{ label(p.key) }}</strong><br /><span class="cell-secondary">{{ p.description }}</span></span>
          </label>
        </fieldset>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save permissions' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'view' && target" :title="target.display_name" @close="close">
      <div class="stack">
        <dl class="details">
          <dt>Username</dt><dd class="mono">{{ target.username ?? target.email ?? '—' }}</dd>
          <dt>Mobile</dt><dd class="mono">{{ target.phone ?? '—' }}</dd>
          <dt>Status</dt><dd>{{ target.status === 'disabled' ? 'suspended' : target.status }}</dd>
          <dt>Password</dt><dd>{{ target.must_change_password ? 'Temporary, must change at first sign-in' : 'Set, changed ' + formatTime(target.password_changed_at) }}</dd>
          <dt>Two-step</dt><dd>{{ target.mfa_enabled ? 'On' : 'Not set up' }}</dd>
          <dt>Permissions</dt><dd><span v-for="key in target.permissions" :key="key" class="badge badge-outline">{{ label(key) }}</span><span v-if="target.permissions.length === 0" class="muted">None</span></dd>
          <dt>Added</dt><dd>{{ formatTime(target.created_at) }}</dd>
        </dl>
        <div class="dialog-actions"><button class="btn btn-outline" type="button" @click="close">Close</button></div>
      </div>
    </AppDialog>

    <AppDialog v-if="dialog === 'confirm' && target" :title="confirmText.title" :busy="busy" @close="close">
      <div class="stack">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <p>{{ confirmText.body }}</p>
        <div class="dialog-actions">
          <button class="btn" :class="{ 'btn-destructive': confirmKind === 'suspend' }" type="button" :disabled="busy" @click="confirm">{{ busy ? 'Working…' : confirmText.button }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </div>
    </AppDialog>

    <AppDialog v-if="dialog === 'handover' && handover" title="Hand over sign-in details" @close="close">
      <div class="stack">
        <p class="muted">Give these to {{ handover.staff.display_name }} privately (in person or a direct message). They must choose a new password and set up two-step sign-in when they first sign in. This is shown only once.</p>
        <div class="field"><label>Username</label><div class="mono">{{ handover.staff.username }}</div></div>
        <div class="field"><label>Temporary password</label><div class="mono">{{ handover.temporary_password ?? 'The password you typed' }}</div></div>
        <div class="field"><label>Valid until</label><div>{{ formatTime(handover.temporary_password_expires_at) }}</div></div>
        <div class="dialog-actions"><button class="btn" type="button" @click="close">Done</button></div>
      </div>
    </AppDialog>
  </div>
</template>

<style scoped>
.details { display:grid; grid-template-columns:max-content 1fr; gap:8px 16px; margin:0; }
.details dt { color:var(--muted-foreground); }
.details dd { margin:0; }
.stack { display:grid; gap:12px; }
.actions-row { display:flex; flex-wrap:wrap; gap:8px; }
.toolbar { display:flex; gap:12px; flex-wrap:wrap; align-items:flex-end; margin-bottom:8px; }
.toolbar .grow { flex:1 1 240px; }
.summary { margin:0 0 8px; }
.perms { border:0; padding:0; margin:0; display:grid; grid-template-columns:repeat(auto-fit, minmax(230px, 1fr)); gap:8px; }
.perms legend { font-weight:500; margin-bottom:6px; }
.perm { display:flex; gap:8px; align-items:flex-start; }
.badge + .badge { margin-left:4px; }
.who { display:flex; align-items:center; gap:10px; }
.who .cell-secondary, .who .cell-primary { display:block; }
.avatar { display:grid; place-items:center; width:32px; height:32px; flex:none; border-radius:999px; background:var(--muted); color:var(--foreground); font-size:12px; font-weight:500; letter-spacing:.02em; }
</style>
