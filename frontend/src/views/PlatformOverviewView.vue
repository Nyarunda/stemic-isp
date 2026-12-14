<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type PlatformOverview } from '../api'

const data = ref<PlatformOverview | null>(null)
const error = ref('')
const maxMonth = computed(() => Math.max(1, ...(data.value?.signups.map((m) => m.count) ?? [0])))
const monthLabel = (ym: string) => new Date(ym + '-01T00:00:00').toLocaleDateString('en-KE', { month: 'short' })

onMounted(async () => {
  try {
    data.value = await api<PlatformOverview>('GET', '/platform/overview')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
})
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Platform overview</h1>
        <p class="muted">ISP organisations across the platform. No customer or payment data is shown here.</p>
      </div>
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>

    <template v-if="data">
      <div class="grid-4">
        <RouterLink to="/platform/tenants" class="card kpi link" aria-label="ISP organisations">
          <div class="card-header"><span class="description">ISP organisations</span></div>
          <div class="card-content kpi-value">{{ data.tenants.total.toLocaleString() }}</div>
          <div class="card-content muted small">{{ data.tenants.active }} active · {{ data.tenants.paused }} paused · {{ data.tenants.closed }} closed</div>
        </RouterLink>
        <div class="card kpi">
          <div class="card-header"><span class="description">New in 30 days</span></div>
          <div class="card-content kpi-value">{{ data.tenants.new_30_days }}</div>
          <div class="card-content muted small">{{ data.tenants.pending_owner }} waiting for an owner</div>
        </div>
        <RouterLink to="/platform/tenants?tab=invitations" class="card kpi link" aria-label="Open invitations">
          <div class="card-header"><span class="description">Open invitations</span></div>
          <div class="card-content kpi-value">{{ data.invitations.open }}</div>
          <div class="card-content muted small">{{ data.invitations.expiring_24h }} expire within a day</div>
        </RouterLink>
        <div class="card kpi">
          <div class="card-header"><span class="description">Support team</span></div>
          <div class="card-content kpi-value">{{ data.platform_staff }}</div>
          <div class="card-content muted small">active platform staff</div>
        </div>
      </div>

      <div v-if="data.tenants.active_without_staff" class="notice">
        {{ data.tenants.active_without_staff }} active {{ data.tenants.active_without_staff === 1 ? 'organisation has' : 'organisations have' }} nobody who can sign in. Open ISP organisations to recover an owner.
      </div>

      <div class="card">
        <div class="card-header"><h2>New ISPs per month</h2><p class="description">Last {{ data.signups.length }} months (Nairobi time)</p></div>
        <div class="card-content">
          <ul class="bars" role="list" aria-label="New ISP organisations per month">
            <li v-for="m in data.signups" :key="m.month">
              <span class="bar-value">{{ m.count || '' }}</span>
              <span class="bar" :class="{ empty: !m.count }" :style="{ height: Math.max(m.count ? 4 : 2, Math.round((m.count / maxMonth) * 100)) + 'px' }" />
              <span class="bar-label">{{ monthLabel(m.month) }}</span>
            </li>
          </ul>
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.bars { list-style: none; margin: 0; padding: 0; display: flex; gap: 12px; align-items: flex-end; min-height: 140px; }
.bars li { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: flex-end; gap: 4px; }
.bar { width: 100%; max-width: 48px; background: var(--primary, #0f766e); border-radius: 4px 4px 0 0; }
.bar.empty { background: var(--border, #d4d4d8); }
.bar-value { font-size: 0.75rem; min-height: 1em; }
.bar-label { font-size: 0.75rem; color: var(--muted-foreground, #6b7280); }
</style>
