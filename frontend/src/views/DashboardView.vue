<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, formatTime, type AuditRow, type Member } from '../api'
import { can, session } from '../session'

interface Org { id: string; slug: string; display_name: string; status: string; created_at: string; members: number }

const org = ref<Org | null>(null)
const members = ref<Member[]>([])
const audit = ref<AuditRow[]>([])
const error = ref('')

const mfaShare = computed(() => {
  if (members.value.length === 0) return '—'
  const on = members.value.filter((m) => m.mfa_enabled).length
  return `${on} / ${members.value.length}`
})

onMounted(async () => {
  try {
    if (!session.me?.active_tenant) return
    org.value = await api<Org>('GET', '/org')
    if (can('users.read')) members.value = await api<Member[]>('GET', '/users')
    if (can('audit.read')) audit.value = await api<AuditRow[]>('GET', '/audit?limit=8')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
})
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>{{ org?.display_name ?? 'Dashboard' }}</h1>
        <p v-if="org" class="muted mono">{{ org.slug }}</p>
      </div>
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>
    <p v-if="!session.me?.active_tenant" class="notice">Choose an ISP, or open ISP organisations to manage the platform.</p>

    <div v-if="org" class="grid-4">
      <div class="card kpi">
        <div class="card-header"><span class="description">Active staff</span></div>
        <div class="card-content kpi-value">{{ org.members }}</div>
      </div>
      <div class="card kpi">
        <div class="card-header"><span class="description">Two-step sign-in</span></div>
        <div class="card-content kpi-value">{{ mfaShare }}</div>
      </div>
      <div class="card kpi">
        <div class="card-header"><span class="description">Your role</span></div>
        <div class="card-content kpi-value role">{{ session.me?.active_tenant?.role }}</div>
      </div>
      <div class="card kpi">
        <div class="card-header"><span class="description">Status</span></div>
        <div class="card-content">
          <span class="badge" :class="org.status === 'active' ? 'badge-success' : 'badge-warning'">{{ org.status }}</span>
        </div>
      </div>
    </div>

    <div v-if="audit.length" class="card card-flush">
      <div class="card-header">
        <h2>Recent activity</h2>
        <p class="description">Latest audit records for this ISP</p>
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>When</th><th>Who</th><th>Action</th><th>Result</th></tr></thead>
          <tbody>
            <tr v-for="row in audit" :key="row.id">
              <td class="muted">{{ formatTime(row.occurred_at) }}</td>
              <td>{{ row.actor_email ?? (row.acting_as_platform ? 'Stemic support' : '—') }}</td>
              <td class="mono">{{ row.action }}</td>
              <td>
                <span class="badge" :class="row.outcome === 'success' ? 'badge-success' : row.outcome === 'denied' ? 'badge-warning' : 'badge-destructive'">
                  {{ row.outcome }}
                </span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  </div>
</template>

<style scoped>
.role { font-size: 22px; line-height: 30px; text-transform: capitalize; }
</style>
