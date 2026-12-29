<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, ApiError, formatMinor, formatTime, type AuditRow, type JournalEntry, type Member } from '../api'
import { canPlatform } from '../session'
import { notify } from '../ui'
import RowActions, { type Action } from '../components/RowActions.vue'
import Empty from '../components/Empty.vue'
import TenantHostsCard from './TenantHostsCard.vue'
import TenantSmsCreditsCard from './TenantSmsCreditsCard.vue'

// Opened as a window over the ISP list; the list passes the ISP's id.
const props = defineProps<{ tenantId: string }>()
const tenantId = computed(() => props.tenantId)
const tabs = computed(() =>
  [
    { key: 'members', label: 'Staff', show: canPlatform('platform.members.read') },
    { key: 'transactions', label: 'Transactions', show: canPlatform('platform.transactions.read') },
    { key: 'audit', label: 'Activity', show: canPlatform('platform.audit.read') },
    { key: 'hosts', label: 'Web addresses', show: canPlatform('platform.tenants.read') },
    { key: 'sms', label: 'SMS credits', show: canPlatform('platform.tenants.read') },
  ].filter((t) => t.show),
)
const tab = ref('')
const members = ref<Member[]>([])
const entries = ref<JournalEntry[]>([])
const audit = ref<AuditRow[]>([])
const error = ref('')
const loading = ref(false)
// Activity log split into kinds by the start of the action name, plus a Failed filter.
type AuditKind = 'all' | 'access' | 'money' | 'customers' | 'network' | 'support' | 'failed'
const kindPrefixes: Record<Exclude<AuditKind, 'all' | 'failed'>, string[]> = {
  access: ['auth.', 'device.', 'invitations.', 'secrets.'],
  money: ['payments.', 'invoices.', 'journal.', 'billing.', 'mpesa.', 'accounts.'],
  customers: ['customers.', 'customer.', 'plans.', 'services.', 'hotspot.', 'portal.'],
  network: ['routers.', 'network.', 'session.'],
  support: ['platform.', 'sms.'],
}
const auditFilters: { key: AuditKind; label: string }[] = [
  { key: 'all', label: 'All' }, { key: 'access', label: 'Sign-in and access' }, { key: 'money', label: 'Money' },
  { key: 'customers', label: 'Customers and plans' }, { key: 'network', label: 'Network' }, { key: 'support', label: 'Support and SMS' }, { key: 'failed', label: 'Failed or refused' },
]
const auditView = ref<AuditKind>('all')
const auditShown = computed(() => audit.value.filter((r) => {
  const k = auditView.value
  if (k === 'all') return true
  if (k === 'failed') return r.outcome !== 'success'
  return kindPrefixes[k].some((prefix) => r.action.startsWith(prefix))
}))

// Support can deactivate an ISP staff member or change their role; owners stay with the ISP.
const manageMembers = computed(() => canPlatform('platform.members.manage'))
const roleChoices = ['admin', 'finance', 'support', 'technician', 'viewer']
const editing = ref<{ member: Member; kind: 'role' | 'status' } | null>(null)
const editRole = ref('viewer')
const saving = ref(false)
function memberActions(m: Member): Action[] {
  if (!manageMembers.value || m.role === 'owner') return []
  return [
    { key: 'role', label: 'Change role', icon: 'shield', short: 'Role' },
    m.membership_status === 'active'
      ? { key: 'off', label: 'Deactivate', destructive: true, icon: 'ban', short: 'Deactivate' }
      : { key: 'on', label: 'Reactivate', icon: 'play', short: 'Reactivate' },
  ]
}
function memberAction(m: Member, key: string) {
  error.value = ''
  if (key === 'role') { editRole.value = roleChoices.includes(m.role) ? m.role : 'viewer'; editing.value = { member: m, kind: 'role' } }
  else { editing.value = { member: m, kind: 'status' } }
}
async function saveMember() {
  const e = editing.value
  if (!e || saving.value) return
  saving.value = true
  error.value = ''
  const activating = e.member.membership_status !== 'active'
  try {
    await api('PATCH', `/platform/tenants/${tenantId.value}/members/${e.member.user_id}`,
      e.kind === 'role' ? { role: editRole.value } : { status: activating ? 'active' : 'suspended' })
    notify('success', e.kind === 'role' ? 'updated' : activating ? 'staffReactivated' : 'staffSuspended')
    editing.value = null
    members.value = await api<Member[]>('GET', `/platform/tenants/${tenantId.value}/members`)
  } catch (err) {
    error.value = err instanceof ApiError ? err.message : String(err)
  } finally {
    saving.value = false
  }
}

const total = (e: JournalEntry) => e.lines.reduce((sum, l) => sum + l.debit_minor, 0)

async function open(key: string) {
  tab.value = key
  error.value = ''
  loading.value = true
  const base = `/platform/tenants/${tenantId.value}`
  try {
    if (key === 'members') members.value = await api<Member[]>('GET', `${base}/members`)
    if (key === 'transactions') entries.value = await api<JournalEntry[]>('GET', `${base}/journal/entries?limit=100`)
    if (key === 'hosts' || key === 'sms') { /* these panels load themselves */ }
    if (key === 'audit') audit.value = await api<AuditRow[]>('GET', `${base}/audit?limit=200`)
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  if (tabs.value[0]) open(tabs.value[0].key)
})
</script>

<template>
  <div class="stack">
    <p class="muted">{{ manageMembers ? 'Each view and change is recorded in this ISP\'s activity log under your name.' : 'Read-only. Each view is recorded in this ISP\'s activity log under your name.' }}</p>
    <div class="tabs" role="tablist" aria-label="Support view sections">
      <button
        v-for="t in tabs" :key="t.key" type="button" role="tab" class="tab"
        :class="{ active: tab === t.key }" :aria-selected="tab === t.key" @click="open(t.key)"
      >{{ t.label }}</button>
    </div>
    <p v-if="tabs.length === 0" class="empty">You have no support permissions for ISP data.</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <Empty v-if="loading" loading text="" />

    <div v-if="tab === 'members' && editing" class="card">
      <form class="card-content form-grid" @submit.prevent="saveMember">
        <p v-if="editing.kind === 'role'" class="muted">Change the role of {{ editing.member.display_name }}. They are signed out of this ISP and sign in again with the new role.</p>
        <p v-else-if="editing.member.membership_status === 'active'" class="muted">Deactivate {{ editing.member.display_name }}? They cannot use this ISP and are signed out. Reactivate them later if needed.</p>
        <p v-else class="muted">Reactivate {{ editing.member.display_name }}?</p>
        <div v-if="editing.kind === 'role'" class="field">
          <label for="member-role">Role</label>
          <select id="member-role" v-model="editRole" class="input"><option v-for="r in roleChoices" :key="r" :value="r">{{ r }}</option></select>
        </div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="saving">{{ saving ? 'Saving…' : 'Confirm' }}</button>
          <button class="btn btn-outline" type="button" :disabled="saving" @click="editing = null">Cancel</button>
        </div>
      </form>
    </div>

    <div v-if="tab === 'members' && !loading" class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Name</th><th>Role</th><th>Two-step</th><th>Status</th><th>Joined</th><th v-if="manageMembers">Actions</th></tr></thead>
          <tbody>
            <tr v-for="m in members" :key="m.user_id">
              <td><div class="cell-primary">{{ m.display_name }}</div><div class="cell-secondary">{{ m.email ?? m.username }}<template v-if="m.phone"> · {{ m.phone }}</template></div></td>
              <td>{{ m.role }}</td>
              <td>{{ m.mfa_enabled ? 'On' : 'Off' }}</td>
              <td>{{ m.membership_status }} / {{ m.account_status }}</td>
              <td class="muted">{{ formatTime(m.joined_at) }}</td>
              <td v-if="manageMembers"><RowActions :actions="memberActions(m)" :label="'Actions for ' + m.display_name" @select="memberAction(m, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="members.length === 0" text="No staff." />
      </div>
    </div>

    <div v-if="tab === 'transactions' && !loading" class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Posted</th><th>Memo</th><th>Lines</th><th class="num">Amount</th><th>Status</th></tr></thead>
          <tbody>
            <tr v-for="e in entries" :key="e.id">
              <td><div>{{ formatTime(e.posted_at) }}</div><div class="cell-secondary">{{ e.posted_by_email }}</div></td>
              <td><div>{{ e.memo || '—' }}</div><div class="cell-secondary mono">{{ e.idempotency_key }}</div></td>
              <td class="cell-secondary">
                <div v-for="l in e.lines" :key="l.line_no" class="mono">
                  {{ l.account_code }} {{ l.debit_minor ? 'Dr ' + formatMinor(l.debit_minor, e.currency) : 'Cr ' + formatMinor(l.credit_minor, e.currency) }}
                </div>
              </td>
              <td class="num">{{ formatMinor(total(e), e.currency) }}</td>
              <td>
                <span v-if="e.reverses_entry_id" class="badge badge-outline">Reversal</span>
                <span v-else-if="e.reversed_by" class="badge badge-warning">Reversed</span>
                <span v-else class="badge badge-success">Posted</span>
              </td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="entries.length === 0" text="No transactions." />
      </div>
    </div>

    <div v-if="tab === 'audit' && !loading" class="card card-flush">
      <div class="subtabs" role="tablist" aria-label="Activity filter">
        <button v-for="f in auditFilters" :key="f.key" type="button" role="tab" class="pill" :class="{ active: auditView === f.key }" :aria-selected="auditView === f.key" @click="auditView = f.key">{{ f.label }}</button>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>When</th><th>Who</th><th>Action</th><th>Outcome</th></tr></thead>
          <tbody>
            <tr v-for="row in auditShown" :key="row.id">
              <td class="muted">{{ formatTime(row.occurred_at) }}</td>
              <td>{{ row.actor_email ?? (row.acting_as_platform ? `Stemic support${row.details.staff ? ` (${String(row.details.staff)})` : ''}` : '—') }}</td>
              <td class="mono">{{ row.action }}</td>
              <td><span class="badge" :class="row.outcome === 'success' ? 'badge-success' : 'badge-warning'">{{ row.outcome }}</span></td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="auditShown.length === 0" text="No activity." />
      </div>
    </div>
    <TenantHostsCard v-if="tab === 'hosts'" :tenant-id="tenantId" />
    <TenantSmsCreditsCard v-if="tab === 'sms'" :tenant-id="tenantId" />
  </div>
</template>

<style scoped>
.tabs { display: flex; gap: 4px; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
.tab { appearance: none; background: none; border: 0; border-bottom: 2px solid transparent; padding: 8px 12px; margin-bottom: -1px; font: inherit; font-weight: 500; color: var(--muted-foreground); cursor: pointer; }
.tab:hover { color: var(--foreground); }
.tab.active { color: var(--foreground); border-bottom-color: var(--foreground); }
.tab:focus-visible { outline: 2px solid var(--ring); outline-offset: -2px; border-radius: var(--radius-sm); }
.subtabs { display: flex; flex-wrap: wrap; gap: 6px; padding: 10px 12px; border-bottom: 1px solid var(--border); }
.pill { appearance: none; background: none; border: 1px solid var(--border); border-radius: 999px; padding: 3px 10px; font: inherit; font-size: 12px; color: var(--muted-foreground); cursor: pointer; }
.pill.active { background: var(--foreground); border-color: var(--foreground); color: var(--background); }
.stack { display: grid; gap: 12px; min-height: 360px; align-content: start; }
</style>
