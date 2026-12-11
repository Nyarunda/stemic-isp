<script setup lang="ts">
import AppDialog from '../components/AppDialog.vue'
import { notify } from '../ui'
import { computed, onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type TenantSummary, type IssuedInvitation } from '../api'
import InvitationList from '../components/InvitationList.vue'
import InvitationDelivery from '../components/InvitationDelivery.vue'
import { canPlatform } from '../session'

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
const supportViews = computed(() =>
  ['platform.members.read', 'platform.audit.read', 'platform.transactions.read'].some(canPlatform),
)
const tenantNames = computed(() => Object.fromEntries(rows.value.map(t => [t.id, t.display_name])))

async function load() {
  try {
    rows.value = await api<TenantSummary[]>('GET', '/platform/tenants')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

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
      <button v-if="canManage" class="btn" type="button" @click="showForm = true; issued = null">{{ showForm ? 'Cancel' : 'New ISP' }}</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <AppDialog v-if="showForm || issued" :title="issued ? 'Invitation details' : 'New ISP'" :busy="busy" @close="showForm = false; issued = null">
    <InvitationDelivery v-if="issued" :issued="issued" @dismiss="issued = null; showForm = false" />
    <form v-else class="card" @submit.prevent="create">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="card-header"><h2>New ISP</h2><p class="description">Creates the organisation and invites its first owner. Access begins only after the recipient accepts.</p></div>
      <div class="card-content form-grid">
        <div class="field"><label for="dn">ISP name</label><input id="dn" v-model="form.display_name" class="input" required /></div>
        <div class="field"><label for="sl">Slug</label><input id="sl" v-model="form.slug" class="input mono" placeholder="oxywifi" required /></div>
        <div class="field"><label for="on">Owner name</label><input id="on" v-model="form.owner_name" class="input" required /></div>
        <div class="field"><label for="oe">Owner email</label><input id="oe" v-model="form.owner_email" class="input" type="email" required /></div>
        <button class="btn" type="submit" :disabled="busy">Create and invite owner</button>
      </div>
    </form>
    </AppDialog>
    <form v-if="recoverId" class="card" @submit.prevent="recover">
      <div class="card-header"><h2>Recover owner invitation</h2><p class="description">For an ISP with no active owner. Revoke any previous pending owner invitation first, or use Resend to keep its recipient.</p></div>
      <div class="card-content form-grid">
        <div class="field"><label for="recover-name">Owner name</label><input id="recover-name" v-model="recovery.display_name" class="input" required /></div>
        <div class="field"><label for="recover-email">Owner email</label><input id="recover-email" v-model="recovery.email" class="input" type="email" required /></div>
        <button class="btn" type="submit" :disabled="busy">Send replacement invitation</button>
        <button class="btn btn-outline" type="button" @click="recoverId = ''">Cancel</button>
      </div>
    </form>
    <InvitationList v-if="canManage" path="/platform/tenant-invitations" :revision="revision" :tenant-names="tenantNames" @issued="issued = $event" @changed="load" />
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
                <RouterLink v-if="supportViews" :to="`/platform/tenants/${t.id}`" class="btn btn-outline btn-sm">Support view</RouterLink>
                <button v-if="canManage && (t.status === 'pending_owner' || t.status === 'active')" type="button" class="btn btn-outline btn-sm" @click="recoverId = t.id">Recover owner</button>
              </td>
            </tr>
          </tbody>
        </table>
        <p v-if="rows.length === 0" class="empty">No ISPs yet.</p>
      </div>
    </div>
  </div>
</template>
