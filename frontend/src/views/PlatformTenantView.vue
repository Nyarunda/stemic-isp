<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import { api, ApiError, formatMinor, formatTime, type AuditRow, type JournalEntry, type Member } from '../api'
import { canPlatform } from '../session'
import TenantHostsCard from './TenantHostsCard.vue'
import TenantSmsCreditsCard from './TenantSmsCreditsCard.vue'

const route = useRoute()
const tenantId = computed(() => String(route.params.id))
const tabs = computed(() =>
  [
    { key: 'members', label: 'Staff', show: canPlatform('platform.members.read') },
    { key: 'transactions', label: 'Transactions', show: canPlatform('platform.transactions.read') },
    { key: 'audit', label: 'Activity', show: canPlatform('platform.audit.read') },
  ].filter((t) => t.show),
)
const tab = ref('')
const members = ref<Member[]>([])
const entries = ref<JournalEntry[]>([])
const audit = ref<AuditRow[]>([])
const error = ref('')
const loading = ref(false)

const total = (e: JournalEntry) => e.lines.reduce((sum, l) => sum + l.debit_minor, 0)

async function open(key: string) {
  tab.value = key
  error.value = ''
  loading.value = true
  const base = `/platform/tenants/${tenantId.value}`
  try {
    if (key === 'members') members.value = await api<Member[]>('GET', `${base}/members`)
    if (key === 'transactions') entries.value = await api<JournalEntry[]>('GET', `${base}/journal/entries?limit=100`)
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
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Support view</h1>
        <p class="muted">Read-only. Each view is recorded in this ISP's activity log under your name.</p>
      </div>
      <RouterLink class="btn btn-outline" to="/platform/tenants">Back to ISPs</RouterLink>
    </div>
    <div class="tabs" role="tablist">
      <button
        v-for="t in tabs" :key="t.key" type="button" role="tab" class="btn btn-sm"
        :class="tab === t.key ? '' : 'btn-outline'" :aria-selected="tab === t.key" @click="open(t.key)"
      >{{ t.label }}</button>
    </div>
    <p v-if="tabs.length === 0" class="empty">You have no support permissions for ISP data.</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="loading" class="muted">Loading…</p>

    <div v-if="tab === 'members' && !loading" class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Name</th><th>Role</th><th>Two-step</th><th>Status</th><th>Joined</th></tr></thead>
          <tbody>
            <tr v-for="m in members" :key="m.user_id">
              <td><div class="cell-primary">{{ m.display_name }}</div><div class="cell-secondary">{{ m.email }}<template v-if="m.phone"> · {{ m.phone }}</template></div></td>
              <td>{{ m.role }}</td>
              <td>{{ m.mfa_enabled ? 'On' : 'Off' }}</td>
              <td>{{ m.membership_status }} / {{ m.account_status }}</td>
              <td class="muted">{{ formatTime(m.joined_at) }}</td>
            </tr>
          </tbody>
        </table>
        <p v-if="members.length === 0" class="empty">No staff.</p>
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
        <p v-if="entries.length === 0" class="empty">No transactions.</p>
      </div>
    </div>

    <div v-if="tab === 'audit' && !loading" class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>When</th><th>Who</th><th>Action</th><th>Outcome</th></tr></thead>
          <tbody>
            <tr v-for="row in audit" :key="row.id">
              <td class="muted">{{ formatTime(row.occurred_at) }}</td>
              <td>{{ row.actor_email ?? (row.acting_as_platform ? `Stemic support${row.details.staff ? ` (${String(row.details.staff)})` : ''}` : '—') }}</td>
              <td class="mono">{{ row.action }}</td>
              <td><span class="badge" :class="row.outcome === 'success' ? 'badge-success' : 'badge-warning'">{{ row.outcome }}</span></td>
            </tr>
          </tbody>
        </table>
        <p v-if="audit.length === 0" class="empty">No activity.</p>
      </div>
    </div>
    <TenantHostsCard :tenant-id="tenantId" />
    <TenantSmsCreditsCard :tenant-id="tenantId" />
  </div>
</template>

<style scoped>
.tabs { display: flex; gap: 6px; }
</style>
