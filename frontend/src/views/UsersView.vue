<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import { notify } from '../ui'
import { computed, onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type Member, type Role, type IssuedInvitation, type DirectCredentials } from '../api'
import { can, session } from '../session'
import TabBar from '../components/TabBar.vue'
import { useTab } from '../tabs'
import InvitationList from '../components/InvitationList.vue'
import InvitationDelivery from '../components/InvitationDelivery.vue'
import SignInHandover from '../components/SignInHandover.vue'
import RowActions, { type Action } from '../components/RowActions.vue'

const members = ref<Member[]>([])
const roles = ref<Role[]>([])
const error = ref('')
const form = reactive({ email: '', display_name: '', role: 'support' })
const issued = ref<IssuedInvitation | null>(null)
const revision = ref(0)
const issuing = ref(false)
const showForm = ref(false)
// Staff without email: a username and temporary password handed over instead of an invitation.
const mode = ref<'invite' | 'direct'>('invite')
const direct = reactive({ display_name: '', username: '', phone: '', email: '', password: '', role: 'support' })
const handover = ref<DirectCredentials | null>(null)
const resetting = ref<Member | null>(null)

const myRank = computed(() => roles.value.find((r) => r.key === session.me?.active_tenant?.role)?.rank ?? 0)
const assignable = computed(() => roles.value.filter((r) => r.rank <= myRank.value))
const manage = computed(() => can('users.manage'))
// Narrow the list as you type; the list is small, so this runs in the browser.
const find = ref('')
const roleFilter = ref('')
const statusFilter = ref('')
const shown = computed(() => {
  const q = find.value.trim().toLowerCase()
  return members.value.filter((m) =>
    (!roleFilter.value || m.role === roleFilter.value)
    && (!statusFilter.value || m.membership_status === statusFilter.value)
    && (!q || [m.display_name, m.email, m.username, m.phone].some((v) => v?.toLowerCase().includes(q))))
})

async function load() {
  error.value = ''
  try {
    members.value = await api<Member[]>('GET', '/users')
    if (can('roles.read')) roles.value = await api<Role[]>('GET', '/roles')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function create() {
  error.value = ''
  issuing.value = true
  try {
    issued.value = await api<IssuedInvitation>('POST', '/invitations', { ...form })
    Object.assign(form, { email: '', display_name: '', role: 'support' })
    showForm.value = false
    notify('success','invited')
    revision.value++
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    issuing.value = false
  }
}

async function createDirect() {
  error.value = ''
  issuing.value = true
  try {
    handover.value = await api<DirectCredentials>('POST', '/users/direct', {
      username: direct.username, display_name: direct.display_name, role: direct.role,
      phone: direct.phone, email: direct.email, temporary_password: direct.password,
    })
    Object.assign(direct, { display_name: '', username: '', phone: '', email: '', password: '', role: 'support' })
    showForm.value = false
    notify('success', 'created')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    issuing.value = false
  }
}

async function resetPassword() {
  const member = resetting.value
  if (!member) return
  error.value = ''
  issuing.value = true
  try {
    handover.value = await api<DirectCredentials>('POST', `/users/${member.user_id}/reset-password`, {})
    resetting.value = null
    notify('success', 'passwordReset')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    issuing.value = false
  }
}

function rowActions(m: Member): Action[] {
  if (m.user_id === session.me?.user_id) return []
  const rank = roles.value.find((r) => r.key === m.role)?.rank ?? 0
  const list: Action[] = []
  if (m.can_reset_password && rank <= myRank.value) list.push({ key: 'reset', label: 'Reset password', icon: 'reset', short: 'Reset' })
  list.push(m.membership_status === 'active'
    ? { key: 'suspend', label: 'Suspend', destructive: true, icon: 'ban', short: 'Suspend' }
    : { key: 'reactivate', label: 'Reactivate', icon: 'play', short: 'Resume' })
  return list
}
function rowAction(m: Member, key: string) {
  if (key === 'reset') { error.value = ''; handover.value = null; resetting.value = m }
  else if (key === 'suspend') void update(m, { status: 'suspended' })
  else if (key === 'reactivate') void update(m, { status: 'active' })
}
function openForm() { showForm.value = true; issued.value = null; handover.value = null; mode.value = 'invite'; error.value = '' }
function closeAll() { if (issuing.value) return; showForm.value = false; issued.value = null; handover.value = null; resetting.value = null; error.value = '' }

async function update(member: Member, change: { role?: string; status?: string }) {
  error.value = ''
  try {
    await api('PATCH', `/users/${member.user_id}`, change)
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
    await load()
  }
}

onMounted(load)
const tabList = [{ key: 'staff', label: 'Staff' }, { key: 'roles', label: 'Roles' }]
const { tab, setTab } = useTab(() => tabList.map((t) => t.key))
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Staff and roles</h1>
        <p class="muted">Who can sign in to this ISP, and what they can do.</p>
      </div>
      <button v-if="manage" class="btn" type="button" @click="openForm">Add staff</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="showForm || issued || handover || resetting" :title="handover ? 'Sign-in details' : issued ? 'Invitation details' : resetting ? 'Reset password' : 'Add staff'" :busy="issuing" @close="closeAll">
      <SignInHandover v-if="handover" :username="handover.username" :password="handover.temporary_password" :expires="handover.temporary_password_expires_at" @dismiss="closeAll" />
      <InvitationDelivery v-else-if="issued" :issued="issued" @dismiss="closeAll" />
      <div v-else-if="resetting" class="stack">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <p>{{ resetting.display_name }}'s current password stops working and they are signed out. A new temporary password is shown once; they must change it at next sign-in.</p>
        <div class="dialog-actions">
          <button class="btn" type="button" :disabled="issuing" @click="resetPassword">{{ issuing ? 'Working…' : 'Reset password' }}</button>
          <button class="btn btn-outline" type="button" :disabled="issuing" @click="closeAll">Cancel</button>
        </div>
      </div>
      <form v-else class="dialog-form" :aria-label="mode === 'invite' ? 'Invite staff' : 'Give staff a sign-in'" @submit.prevent="mode === 'invite' ? create() : createDirect()">
        <div class="seg" role="radiogroup" aria-label="How they get access">
          <button type="button" role="radio" class="pill" :class="{ active: mode === 'invite' }" :aria-checked="mode === 'invite'" @click="mode = 'invite'">Invite by email</button>
          <button type="button" role="radio" class="pill" :class="{ active: mode === 'direct' }" :aria-checked="mode === 'direct'" @click="mode = 'direct'">Give a username and password</button>
        </div>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <p class="muted hint">{{ mode === 'invite' ? 'Recipients choose their own password. Owners and Finance must set up two-step sign-in.' : 'No email needed. They sign in with the username or mobile number and must change the temporary password at first sign-in.' }}</p>
        <template v-if="mode === 'invite'">
          <div class="field"><label for="n">Name</label><input id="n" v-model="form.display_name" class="input" required /></div>
          <div class="field"><label for="e">Email</label><input id="e" v-model="form.email" class="input" type="email" required /></div>
          <div class="field">
            <label for="r">Role</label>
            <select id="r" v-model="form.role" class="input"><option v-for="r in assignable" :key="r.key" :value="r.key">{{ r.name }}</option></select>
          </div>
        </template>
        <template v-else>
          <div class="field"><label for="dn">Name</label><input id="dn" v-model="direct.display_name" class="input" required maxlength="200" autocomplete="off" /></div>
          <div class="field"><label for="du">Username</label><input id="du" v-model="direct.username" class="input mono" required minlength="3" maxlength="32" autocapitalize="none" autocomplete="off" placeholder="jane.doe" /></div>
          <div class="field"><label for="dp">Mobile number (optional)</label><input id="dp" v-model="direct.phone" class="input mono" type="tel" inputmode="tel" placeholder="0712 345 678" autocomplete="off" /></div>
          <div class="field"><label for="de">Email (optional)</label><input id="de" v-model="direct.email" class="input" type="email" autocomplete="off" /></div>
          <div class="field">
            <label for="dr">Role</label>
            <select id="dr" v-model="direct.role" class="input"><option v-for="r in assignable" :key="r.key" :value="r.key">{{ r.name }}</option></select>
          </div>
          <div class="field"><label for="dw">Temporary password (optional)</label><input id="dw" v-model="direct.password" class="input mono" autocomplete="off" placeholder="Leave empty to generate one" /></div>
        </template>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="issuing">{{ issuing ? 'Working…' : mode === 'invite' ? 'Send invitation' : 'Create sign-in' }}</button>
          <button class="btn btn-outline" type="button" :disabled="issuing" @click="closeAll">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <TabBar :tabs="tabList" :model-value="tab" label="Staff sections" @update:model-value="setTab" />

    <InvitationList v-if="manage && tab === 'staff'" path="/invitations" :revision="revision" @changed="load" />

    <div v-if="tab === 'staff'" class="card card-flush">
      <div class="card-header filters">
        <input v-model="find" class="input" type="search" placeholder="Name, username, email or mobile" aria-label="Search staff" maxlength="64" />
        <select v-model="roleFilter" class="input" aria-label="Filter by role">
          <option value="">All roles</option>
          <option v-for="r in roles" :key="r.key" :value="r.key">{{ r.name }}</option>
        </select>
        <select v-model="statusFilter" class="input" aria-label="Filter by status">
          <option value="">All statuses</option>
          <option value="active">Active</option>
          <option value="suspended">Suspended</option>
        </select>
      </div>
      <div class="table-wrap">
        <table>
          <thead>
            <tr><th>Person</th><th>Role</th><th>Two-step</th><th>Status</th><th>Joined</th><th v-if="manage">Actions</th></tr>
          </thead>
          <tbody>
            <tr v-for="m in shown" :key="m.user_id">
              <td><div class="cell-primary">{{ m.display_name }}</div><div class="cell-secondary">{{ m.email ?? m.username }}<template v-if="m.phone"> · {{ m.phone }}</template></div></td>
              <td>
                <select
                  v-if="manage && m.user_id !== session.me?.user_id"
                  class="input input-sm"
                  :value="m.role"
                  :aria-label="`Role for ${m.display_name}`"
                  @change="update(m, { role: ($event.target as HTMLSelectElement).value })"
                >
                  <option v-for="r in roles" :key="r.key" :value="r.key" :disabled="r.rank > myRank">{{ r.name }}</option>
                </select>
                <span v-else class="badge badge-outline">{{ m.role }}</span>
              </td>
              <td><span class="badge" :class="m.mfa_enabled ? 'badge-success' : 'badge-outline'">{{ m.mfa_enabled ? 'On' : 'Off' }}</span></td>
              <td>
                <span class="badge" :class="m.membership_status === 'active' ? 'badge-success' : 'badge-destructive'">{{ m.membership_status }}</span>
              </td>
              <td class="muted">{{ formatTime(m.joined_at) }}</td>
              <td v-if="manage" class="num"><RowActions :actions="rowActions(m)" :label="'Actions for ' + m.display_name" @select="rowAction(m, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="shown.length === 0" :text="members.length ? 'No staff match.' : 'No staff yet.'" />
      </div>
    </div>

    <div v-if="tab === 'roles' && roles.length" class="card card-flush">
      <div class="card-header"><h2>Roles</h2><p class="description">Fixed roles in this release; custom roles come later.</p></div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Role</th><th>Can</th><th>Two-step required</th></tr></thead>
          <tbody>
            <tr v-for="r in roles" :key="r.key">
              <td><div class="cell-primary">{{ r.name }}</div><div class="cell-secondary">{{ r.description }}</div></td>
              <td class="mono permissions">{{ r.permissions.join(', ') }}</td>
              <td>{{ r.requires_mfa ? 'Yes' : 'No' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  </div>
</template>

<style scoped>
.seg { display:flex; flex-wrap:wrap; gap:6px; grid-column:1 / -1; }
.pill { appearance:none; background:none; border:1px solid var(--border); border-radius:999px; padding:4px 12px; font:inherit; font-size:13px; color:var(--muted-foreground); cursor:pointer; }
.pill.active { background:var(--foreground); border-color:var(--foreground); color:var(--background); }
.filters { display:flex; flex-wrap:wrap; gap:8px; }
.filters .input { width:auto; min-width:160px; }
.permissions { white-space: normal; max-width: 520px; }
</style>
