<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { api } from '../api'

interface HealthItem { key: string; label: string; status: 'ok' | 'attention'; note: string }
interface Health { items: HealthItem[]; attention: number; database_ms: number; schema_version: number | null; pool: { size: number; idle: number }; note: string }
interface IspRow { id: string; name: string; status: string; attention: number; blocked: number; stage: string; missing: string[] }
interface Readiness { items: IspRow[]; total: number; shown: number; ready: number; preparing: number; note: string }

const health = ref<Health | null>(null)
const readiness = ref<Readiness | null>(null)
const error = ref('')

onMounted(async () => {
  try {
    ;[health.value, readiness.value] = await Promise.all([
      api<Health>('GET', '/platform/health'),
      api<Readiness>('GET', '/platform/readiness'),
    ])
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
})
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Platform health</h1>
        <p class="muted">Whether this deployment is set up safely, and how ready each ISP is. No customer or payment data is shown.</p>
      </div>
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>

    <div v-if="health" class="card">
      <div class="card-header">
        <h2>This deployment</h2>
        <p class="description">
          {{ health.attention ? health.attention + ' to look at' : 'Nothing to look at' }} · database answered in {{ health.database_ms }} ms ·
          version {{ health.schema_version ?? '?' }} · connections {{ health.pool.size - health.pool.idle }} busy of {{ health.pool.size }}
        </p>
      </div>
      <div class="card-content">
        <table>
          <tbody>
            <tr v-for="i in health.items" :key="i.key">
              <td>{{ i.label }}</td>
              <td><span class="badge" :class="i.status === 'ok' ? 'badge-success' : 'badge-warning'">{{ i.status === 'ok' ? 'OK' : 'Look at this' }}</span></td>
              <td class="muted small">{{ i.note }}</td>
            </tr>
          </tbody>
        </table>
        <p class="muted small">{{ health.note }}</p>
      </div>
    </div>

    <div v-if="readiness" class="card">
      <div class="card-header">
        <h2>ISP readiness</h2>
        <p class="description">{{ readiness.ready }} ready · {{ readiness.preparing }} still setting up<span v-if="readiness.total > readiness.shown"> · showing {{ readiness.shown }} of {{ readiness.total }}</span></p>
      </div>
      <div class="card-content">
        <table>
          <thead><tr><th>ISP</th><th>Stage</th><th>Still to do</th></tr></thead>
          <tbody>
            <tr v-for="r in readiness.items" :key="r.id">
              <td><RouterLink :to="'/platform/tenants/' + r.id">{{ r.name }}</RouterLink></td>
              <td>{{ r.stage }}</td>
              <td class="small">{{ r.missing.length ? r.missing.join(', ') : 'Nothing' }}<span v-if="r.blocked" class="muted"> · {{ r.blocked }} waiting on approvals</span></td>
            </tr>
          </tbody>
        </table>
        <p class="muted small">{{ readiness.note }}</p>
      </div>
    </div>
  </div>
</template>
