<script setup lang="ts">
import Empty from '../components/Empty.vue'
import { onMounted, ref } from 'vue'
import { api, formatTime, type AuditRow } from '../api'

const rows = ref<AuditRow[]>([])
const error = ref('')

onMounted(async () => {
  try {
    rows.value = await api<AuditRow[]>('GET', '/audit?limit=200')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
})

function outcomeClass(outcome: string) {
  return outcome === 'success' ? 'badge-success' : outcome === 'denied' ? 'badge-warning' : 'badge-destructive'
}
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Audit log</h1>
        <p class="muted">Every sign-in, staff change and financial action. Records cannot be edited or deleted.</p>
      </div>
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>
    <div class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>When</th><th>Who</th><th>Action</th><th>Target</th><th>Result</th><th>Details</th></tr></thead>
          <tbody>
            <tr v-for="row in rows" :key="row.id">
              <td class="muted">{{ formatTime(row.occurred_at) }}</td>
              <td>
                {{ row.actor_email ?? '—' }}
                <span v-if="row.acting_as_platform" class="badge badge-outline">support</span>
              </td>
              <td class="mono">{{ row.action }}</td>
              <td class="mono muted">{{ row.target_type ? `${row.target_type}:${row.target_id}` : '' }}</td>
              <td><span class="badge" :class="outcomeClass(row.outcome)">{{ row.outcome }}</span></td>
              <td class="mono muted details">{{ Object.keys(row.details).length ? JSON.stringify(row.details) : '' }}</td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="rows.length === 0" text="No records yet." />
      </div>
    </div>
  </div>
</template>

<style scoped>
.details { max-width: 360px; white-space: normal; word-break: break-word; }
</style>
