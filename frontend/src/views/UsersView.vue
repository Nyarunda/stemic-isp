<script setup lang="ts">
import AppDialog from '../components/AppDialog.vue'
import { notify } from '../ui'
import { computed, onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type Member, type Role, type IssuedInvitation } from '../api'
import { can, session } from '../session'
import InvitationList from '../components/InvitationList.vue'
import InvitationDelivery from '../components/InvitationDelivery.vue'

const members = ref<Member[]>([])
const roles = ref<Role[]>([])
const error = ref('')
const form = reactive({ email: '', display_name: '', role: 'support' })
const issued = ref<IssuedInvitation | null>(null)
const revision = ref(0)
const issuing = ref(false)
const showForm = ref(false)

const myRank = computed(() => roles.value.find((r) => r.key === session.me?.active_tenant?.role)?.rank ?? 0)
const assignable = computed(() => roles.value.filter((r) => r.rank <= myRank.value))
const manage = computed(() => can('users.manage'))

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
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Staff and roles</h1>
        <p class="muted">Who can sign in to this ISP, and what they can do.</p>
      </div>
      <button v-if="manage" class="btn" type="button" @click="showForm = true; issued = null">{{ showForm ? 'Cancel' : 'Invite staff' }}</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="showForm || issued" :title="issued ? 'Invitation details' : 'Invite staff'" :busy="issuing" @close="showForm = false; issued = null">
    <InvitationDelivery v-if="issued" :issued="issued" @dismiss="issued = null; showForm = false" />
    <form v-else class="card" @submit.prevent="create">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="card-header">
        <h2>Invite staff</h2>
        <p class="description">Recipients choose their own password or sign in to consent. Owners and Finance must set up two-step sign-in.</p>
      </div>
      <div class="card-content form-grid">
        <div class="field"><label for="n">Name</label><input id="n" v-model="form.display_name" class="input" required /></div>
        <div class="field"><label for="e">Email</label><input id="e" v-model="form.email" class="input" type="email" required /></div>
        <div class="field">
          <label for="r">Role</label>
          <select id="r" v-model="form.role" class="input">
            <option v-for="r in assignable" :key="r.key" :value="r.key">{{ r.name }}</option>
          </select>
        </div>
        <button class="btn" type="submit" :disabled="issuing">Send invitation</button>
      </div>
    </form>
    </AppDialog>

    <InvitationList v-if="manage" path="/invitations" :revision="revision" @issued="issued = $event" @changed="load" />

    <div class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead>
            <tr><th>Person</th><th>Role</th><th>Two-step</th><th>Status</th><th>Joined</th><th v-if="manage"></th></tr>
          </thead>
          <tbody>
            <tr v-for="m in members" :key="m.user_id">
              <td><div class="cell-primary">{{ m.display_name }}</div><div class="cell-secondary">{{ m.email }}<template v-if="m.phone"> · {{ m.phone }}</template></div></td>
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
              <td v-if="manage" class="num">
                <button
                  v-if="m.user_id !== session.me?.user_id"
                  class="btn btn-outline btn-sm"
                  type="button"
                  @click="update(m, { status: m.membership_status === 'active' ? 'suspended' : 'active' })"
                >
                  {{ m.membership_status === 'active' ? 'Suspend' : 'Reactivate' }}
                </button>
              </td>
            </tr>
          </tbody>
        </table>
        <p v-if="members.length === 0" class="empty">No staff yet.</p>
      </div>
    </div>

    <div v-if="roles.length" class="card card-flush">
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
.permissions { white-space: normal; max-width: 520px; }
</style>
