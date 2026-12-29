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
  <div class="flex flex-col gap-4">
    <div class="flex items-end justify-between gap-3 flex-wrap">
      <div>
        <h1 class="text-xl font-semibold tracking-tight">Support view</h1>
        <p class="text-sm text-[var(--muted-foreground)]">Read-only. Each view is recorded in this ISP's activity log under your name.</p>
      </div>
      <RouterLink class="btn btn-outline" to="/platform/tenants">Back to ISPs</RouterLink>
    </div>

    <div v-if="tabs.length" class="flex gap-1 border-b border-[var(--border)]">
      <button
        v-for="t in tabs" :key="t.key" type="button" role="tab"
        class="px-3 py-2 text-sm font-medium border-b-2 -mb-px transition-colors"
        :class="tab === t.key ? 'border-[var(--foreground)] text-[var(--foreground)]' : 'border-transparent text-[var(--muted-foreground)] hover:text-[var(--foreground)]'"
        :aria-selected="tab === t.key" @click="open(t.key)"
      >{{ t.label }}</button>
    </div>

    <p v-if="tabs.length === 0" class="text-sm text-[var(--muted-foreground)] text-center py-6">You have no support permissions for ISP data.</p>
    <p v-if="error" class="text-sm text-[var(--destructive)]" role="alert">{{ error }}</p>
    <p v-if="loading" class="text-sm text-[var(--muted-foreground)]">Loading…</p>

    <div v-if="tab === 'members' && !loading" class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] overflow-hidden">
      <div class="overflow-x-auto">
        <table class="w-full border-collapse">
          <thead>
            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--muted)_15%,transparent)]">
              <th class="h-9 px-3 text-left font-medium">Name</th>
              <th class="h-9 px-3 text-left font-medium">Role</th>
              <th class="h-9 px-3 text-left font-medium">Two-step</th>
              <th class="h-9 px-3 text-left font-medium">Status</th>
              <th class="h-9 px-3 text-left font-medium">Joined</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="m in members" :key="m.user_id" class="border-b border-[var(--border)] last:border-0 hover:bg-[color-mix(in_srgb,var(--muted)_50%,transparent)]">
              <td class="px-3 py-2"><div class="font-medium">{{ m.display_name }}</div><div class="text-sm text-[var(--muted-foreground)]">{{ m.email }}<template v-if="m.phone"> · {{ m.phone }}</template></div></td>
              <td class="px-3 py-2">{{ m.role }}</td>
              <td class="px-3 py-2">{{ m.mfa_enabled ? 'On' : 'Off' }}</td>
              <td class="px-3 py-2">{{ m.membership_status }} / {{ m.account_status }}</td>
              <td class="px-3 py-2 text-sm text-[var(--muted-foreground)]">{{ formatTime(m.joined_at) }}</td>
            </tr>
          </tbody>
        </table>
        <p v-if="members.length === 0" class="px-3 py-6 text-center text-sm text-[var(--muted-foreground)]">No staff.</p>
      </div>
    </div>

    <div v-if="tab === 'transactions' && !loading" class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] overflow-hidden">
      <div class="overflow-x-auto">
        <table class="w-full border-collapse">
          <thead>
            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--muted)_15%,transparent)]">
              <th class="h-9 px-3 text-left font-medium">Posted</th>
              <th class="h-9 px-3 text-left font-medium">Memo</th>
              <th class="h-9 px-3 text-left font-medium">Lines</th>
              <th class="h-9 px-3 text-right font-medium">Amount</th>
              <th class="h-9 px-3 text-left font-medium">Status</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="e in entries" :key="e.id" class="border-b border-[var(--border)] last:border-0 hover:bg-[color-mix(in_srgb,var(--muted)_50%,transparent)]">
              <td class="px-3 py-2"><div>{{ formatTime(e.posted_at) }}</div><div class="text-sm text-[var(--muted-foreground)]">{{ e.posted_by_email }}</div></td>
              <td class="px-3 py-2"><div>{{ e.memo || '—' }}</div><div class="text-sm text-[var(--muted-foreground)] font-mono">{{ e.idempotency_key }}</div></td>
              <td class="px-3 py-2 text-sm text-[var(--muted-foreground)]">
                <div v-for="l in e.lines" :key="l.line_no" class="font-mono">
                  {{ l.account_code }} {{ l.debit_minor ? 'Dr ' + formatMinor(l.debit_minor, e.currency) : 'Cr ' + formatMinor(l.credit_minor, e.currency) }}
                </div>
              </td>
              <td class="px-3 py-2 text-right tabular-nums">{{ formatMinor(total(e), e.currency) }}</td>
              <td class="px-3 py-2">
                <span v-if="e.reverses_entry_id" class="inline-flex h-5 items-center rounded-full px-2 text-xs font-medium border border-[var(--border)] text-[var(--muted-foreground)]">Reversal</span>
                <span v-else-if="e.reversed_by" class="inline-flex h-5 items-center rounded-full px-2 text-xs font-medium bg-[color-mix(in_srgb,var(--warning)_10%,transparent)] text-[var(--warning)]">Reversed</span>
                <span v-else class="inline-flex h-5 items-center rounded-full px-2 text-xs font-medium bg-[color-mix(in_srgb,var(--success)_10%,transparent)] text-[var(--success)]">Posted</span>
              </td>
            </tr>
          </tbody>
        </table>
        <p v-if="entries.length === 0" class="px-3 py-6 text-center text-sm text-[var(--muted-foreground)]">No transactions.</p>
      </div>
    </div>

    <div v-if="tab === 'audit' && !loading" class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] overflow-hidden">
      <div class="overflow-x-auto">
        <table class="w-full border-collapse">
          <thead>
            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--muted)_15%,transparent)]">
              <th class="h-9 px-3 text-left font-medium">When</th>
              <th class="h-9 px-3 text-left font-medium">Who</th>
              <th class="h-9 px-3 text-left font-medium">Action</th>
              <th class="h-9 px-3 text-left font-medium">Outcome</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="row in audit" :key="row.id" class="border-b border-[var(--border)] last:border-0 hover:bg-[color-mix(in_srgb,var(--muted)_50%,transparent)]">
              <td class="px-3 py-2 text-sm text-[var(--muted-foreground)]">{{ formatTime(row.occurred_at) }}</td>
              <td class="px-3 py-2">{{ row.actor_email ?? (row.acting_as_platform ? `Stemic support${row.details.staff ? ` (${String(row.details.staff)})` : ''}` : '—') }}</td>
              <td class="px-3 py-2 font-mono text-sm">{{ row.action }}</td>
              <td class="px-3 py-2"><span class="inline-flex h-5 items-center rounded-full px-2 text-xs font-medium" :class="row.outcome === 'success' ? 'bg-[color-mix(in_srgb,var(--success)_10%,transparent)] text-[var(--success)]' : 'bg-[color-mix(in_srgb,var(--warning)_10%,transparent)] text-[var(--warning)]'">{{ row.outcome }}</span></td>
            </tr>
          </tbody>
        </table>
        <p v-if="audit.length === 0" class="px-3 py-6 text-center text-sm text-[var(--muted-foreground)]">No activity.</p>
      </div>
    </div>

    <TenantHostsCard :tenant-id="tenantId" />
    <TenantSmsCreditsCard :tenant-id="tenantId" />
  </div>
</template>
