<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type PlatformPermissionInfo, type StaffCredentials, type StaffMember } from '../api'
import { canPlatform, session } from '../session'

const staff = ref<StaffMember[]>([])
const catalogue = ref<PlatformPermissionInfo[]>([])
const error = ref('')
const busy = ref(false)
const showForm = ref(false)
const form = reactive({ username: '', display_name: '', temporary_password: '', permissions: [] as string[] })
const handover = ref<StaffCredentials | null>(null)
const editing = ref<string | null>(null)
const editPermissions = ref<string[]>([])

// Only permissions you hold can be granted (the server enforces this too).
const grantable = computed(() => catalogue.value.filter((p) => canPlatform(p.key)))
const label = (key: string) => key.replace(/^platform\./, '').replace('.', ' ').replace('_', ' ')

function fail(e: unknown) {
  error.value = e instanceof ApiError ? e.message : String(e)
}

async function load() {
  try {
    ;[staff.value, catalogue.value] = await Promise.all([
      api<StaffMember[]>('GET', '/platform/staff'),
      api<PlatformPermissionInfo[]>('GET', '/platform/permissions'),
    ])
  } catch (e) {
    fail(e)
  }
}

async function create() {
  error.value = ''
  busy.value = true
  try {
    const body = { ...form, temporary_password: form.temporary_password || undefined }
    const created = await api<StaffCredentials>('POST', '/platform/staff', body)
    handover.value = created
    Object.assign(form, { username: '', display_name: '', temporary_password: '', permissions: [] })
    showForm.value = false
    await load()
  } catch (e) {
    fail(e)
  } finally {
    busy.value = false
  }
}

function startEdit(member: StaffMember) {
  editing.value = member.id
  editPermissions.value = [...member.permissions]
}

async function saveEdit(member: StaffMember) {
  error.value = ''
  try {
    await api<StaffMember>('PATCH', `/platform/staff/${member.id}`, { permissions: editPermissions.value })
    editing.value = null
    await load()
  } catch (e) {
    fail(e)
  }
}

async function setStatus(member: StaffMember, status: 'active' | 'disabled') {
  error.value = ''
  try {
    await api<StaffMember>('PATCH', `/platform/staff/${member.id}`, { status })
    await load()
  } catch (e) {
    fail(e)
  }
}

async function reset(member: StaffMember) {
  error.value = ''
  try {
    handover.value = await api<StaffCredentials>('POST', `/platform/staff/${member.id}/reset-password`, {})
    await load()
  } catch (e) {
    fail(e)
  }
}

onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Support team</h1>
        <p class="muted">Your staff sign in with the username you give them and choose their own password on first sign-in. Grant each person only what they need.</p>
      </div>
      <button class="btn" type="button" @click="showForm = !showForm">{{ showForm ? 'Cancel' : 'Add staff member' }}</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>

    <div v-if="handover" class="card">
      <div class="card-header">
        <h2>Hand over sign-in details</h2>
        <p class="description">Give these to {{ handover.staff.display_name }} privately (in person or a direct message). They must choose a new password and set up two-step sign-in when they first sign in.</p>
      </div>
      <div class="card-content form-grid">
        <div class="field"><label>Username</label><div class="mono">{{ handover.staff.username }}</div></div>
        <div class="field">
          <label>Temporary password</label>
          <div class="mono">{{ handover.temporary_password ?? 'The password you typed' }}</div>
        </div>
        <div class="field"><label>Valid until</label><div>{{ formatTime(handover.temporary_password_expires_at) }}</div></div>
        <button class="btn btn-outline" type="button" @click="handover = null">Done</button>
      </div>
    </div>

    <form v-if="showForm" class="card" @submit.prevent="create">
      <div class="card-header"><h2>New staff member</h2></div>
      <div class="card-content form-grid">
        <div class="field"><label for="sn">Name</label><input id="sn" v-model="form.display_name" class="input" required /></div>
        <div class="field">
          <label for="su">Username</label>
          <input id="su" v-model="form.username" class="input mono" placeholder="jane.support" autocapitalize="none" required />
        </div>
        <div class="field">
          <label for="sp">Temporary password (optional)</label>
          <input id="sp" v-model="form.temporary_password" class="input" type="text" autocomplete="off" placeholder="Leave empty to generate one" />
        </div>
      </div>
      <div class="card-content">
        <fieldset class="perms">
          <legend>Permissions</legend>
          <label v-for="p in grantable" :key="p.key" class="perm">
            <input v-model="form.permissions" type="checkbox" :value="p.key" />
            <span><strong>{{ label(p.key) }}</strong><br /><span class="cell-secondary">{{ p.description }}</span></span>
          </label>
        </fieldset>
        <button class="btn" type="submit" :disabled="busy">Create staff member</button>
      </div>
    </form>

    <div class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Staff member</th><th>Permissions</th><th>Status</th><th>Created</th><th>Actions</th></tr></thead>
          <tbody>
            <tr v-for="m in staff" :key="m.id">
              <td>
                <div class="cell-primary">{{ m.display_name }}<span v-if="m.id === session.me?.user_id" class="muted"> (you)</span></div>
                <div class="cell-secondary mono">{{ m.username ?? m.email }}</div>
              </td>
              <td>
                <template v-if="editing === m.id">
                  <label v-for="p in grantable" :key="p.key" class="perm perm-inline">
                    <input v-model="editPermissions" type="checkbox" :value="p.key" /> {{ label(p.key) }}
                  </label>
                </template>
                <template v-else>
                  <span v-for="key in m.permissions" :key="key" class="badge badge-outline">{{ label(key) }}</span>
                  <span v-if="m.permissions.length === 0" class="muted">None</span>
                </template>
              </td>
              <td>
                <span class="badge" :class="m.status === 'active' ? 'badge-success' : 'badge-destructive'">{{ m.status }}</span>
                <div v-if="m.must_change_password" class="cell-secondary">Awaiting first sign-in</div>
                <div v-else-if="!m.mfa_enabled" class="cell-secondary">Two-step not set up</div>
              </td>
              <td class="muted">{{ formatTime(m.created_at) }}</td>
              <td class="actions">
                <template v-if="m.id !== session.me?.user_id">
                  <template v-if="editing === m.id">
                    <button class="btn btn-sm" type="button" @click="saveEdit(m)">Save</button>
                    <button class="btn btn-outline btn-sm" type="button" @click="editing = null">Cancel</button>
                  </template>
                  <template v-else>
                    <button class="btn btn-outline btn-sm" type="button" @click="startEdit(m)">Permissions</button>
                    <button class="btn btn-outline btn-sm" type="button" @click="reset(m)">New temporary password</button>
                    <button v-if="m.status === 'active'" class="btn btn-outline btn-sm" type="button" @click="setStatus(m, 'disabled')">Suspend</button>
                    <button v-else class="btn btn-outline btn-sm" type="button" @click="setStatus(m, 'active')">Reactivate</button>
                  </template>
                </template>
              </td>
            </tr>
          </tbody>
        </table>
        <p v-if="staff.length === 0" class="empty">No staff yet.</p>
      </div>
    </div>
  </div>
</template>

<style scoped>
.perms { border: 0; padding: 0; margin: 0 0 12px; display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 8px; }
.perms legend { font-weight: 500; margin-bottom: 6px; }
.perm { display: flex; gap: 8px; align-items: flex-start; }
.perm-inline { align-items: center; margin-right: 12px; display: inline-flex; }
.actions { display: flex; flex-wrap: wrap; gap: 6px; }
.badge + .badge { margin-left: 4px; }
</style>
