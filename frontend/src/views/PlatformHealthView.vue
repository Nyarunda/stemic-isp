<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api } from '../api'
import { canPlatform } from '../session'
import { notify } from '../ui'

interface HealthItem { key: string; label: string; status: 'ok' | 'attention'; note: string }
interface Health { items: HealthItem[]; attention: number; database_ms: number; schema_version: number | null; pool: { size: number; idle: number }; note: string }
interface IspRow { id: string; name: string; status: string; attention: number; blocked: number; stage: string; missing: string[] }
interface Readiness { items: IspRow[]; total: number; shown: number; ready: number; preparing: number; note: string }

interface BackupRow { id: string; state: 'requested' | 'running' | 'done' | 'failed'; requested_at: string; age_seconds: number; took_seconds: number | null; bytes: number | null; requested_by: string; unpicked: boolean }
interface Backups { items: BackupRow[]; note: string }
const backups = ref<Backups | null>(null)
const asking = ref(false)
const canBackUp = computed(() => canPlatform('platform.staff.manage'))
const active = computed(() => backups.value?.items.some((b) => b.state === 'requested' || b.state === 'running') ?? false)
const stateText = { requested: 'Waiting', running: 'Running', done: 'Done', failed: 'Failed' }
const stateTone = { requested: 'badge-outline', running: 'badge-outline', done: 'badge-success', failed: 'badge-warning' }
const when = (iso: string) => new Intl.DateTimeFormat('en-GB', { timeZone: 'Africa/Nairobi', dateStyle: 'medium', timeStyle: 'short' }).format(new Date(iso))
const size = (bytes: number | null) => (bytes ? (bytes / 1048576).toFixed(1) + ' MB' : '')

async function backUpNow() {
  asking.value = true
  try {
    const res = await api<{ items: BackupRow[] }>('POST', '/platform/backups', {})
    if (backups.value) backups.value.items = res.items
    notify('success', 'requestSent')
  } catch {
    // api() already toasted.
  } finally {
    asking.value = false
  }
}

const health = ref<Health | null>(null)
const readiness = ref<Readiness | null>(null)

onMounted(async () => {
  try {
    ;[health.value, readiness.value, backups.value] = await Promise.all([
      api<Health>('GET', '/platform/health'),
      api<Readiness>('GET', '/platform/readiness'),
      api<Backups>('GET', '/platform/backups'),
    ])
  } catch {
    // api() already toasted.
  }
})
</script>

<template>
  <div class="flex flex-col gap-4">
    <div class="flex items-end justify-between gap-3 flex-wrap">
      <div>
        <h1 class="text-xl font-semibold tracking-tight">Platform health</h1>
        <p class="text-sm text-[var(--muted-foreground)]">Whether this deployment is set up safely, and how ready each ISP is. No customer or payment data is shown.</p>
      </div>
    </div>

    <div v-if="health" class="grid grid-cols-2 lg:grid-cols-4 gap-3">
      <div class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] px-3.5 py-3">
        <p class="text-sm text-[var(--muted-foreground)]">To look at</p>
        <p class="mt-1 text-3xl font-medium tabular-nums tracking-tight">{{ health.attention }}</p>
      </div>
      <div class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] px-3.5 py-3">
        <p class="text-sm text-[var(--muted-foreground)]">Database</p>
        <p class="mt-1 text-3xl font-medium tabular-nums tracking-tight">{{ health.database_ms }}<span class="text-base font-normal text-[var(--muted-foreground)]"> ms</span></p>
      </div>
      <div class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] px-3.5 py-3">
        <p class="text-sm text-[var(--muted-foreground)]">Schema version</p>
        <p class="mt-1 text-3xl font-medium tabular-nums tracking-tight">{{ health.schema_version ?? '?' }}</p>
      </div>
      <div class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] px-3.5 py-3">
        <p class="text-sm text-[var(--muted-foreground)]">Connections</p>
        <p class="mt-1 text-3xl font-medium tabular-nums tracking-tight">{{ health.pool.size - health.pool.idle }}<span class="text-base font-normal text-[var(--muted-foreground)]"> / {{ health.pool.size }}</span></p>
      </div>
    </div>

    <section v-if="health" class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] overflow-hidden">
      <div class="px-3.5 pt-3 pb-2">
        <h2 class="text-base font-medium">This deployment</h2>
        <p class="text-sm text-[var(--muted-foreground)]">{{ health.attention ? health.attention + ' to look at' : 'Nothing to look at' }}</p>
      </div>
      <div class="overflow-x-auto">
        <table class="w-full border-collapse">
          <thead>
            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--muted)_15%,transparent)]">
              <th class="h-9 px-3 text-left font-medium">Check</th>
              <th class="h-9 px-3 text-left font-medium">Status</th>
              <th class="h-9 px-3 text-left font-medium">Note</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="i in health.items" :key="i.key" class="border-b border-[var(--border)] last:border-0 hover:bg-[color-mix(in_srgb,var(--muted)_50%,transparent)]">
              <td class="px-3 py-2 font-medium">{{ i.label }}</td>
              <td class="px-3 py-2">
                <span class="inline-flex h-5 items-center rounded-full px-2 text-xs font-medium" :class="i.status === 'ok' ? 'bg-[color-mix(in_srgb,var(--success)_10%,transparent)] text-[var(--success)]' : 'bg-[color-mix(in_srgb,var(--warning)_10%,transparent)] text-[var(--warning)]'">
                  {{ i.status === 'ok' ? 'OK' : 'Look at this' }}
                </span>
              </td>
              <td class="px-3 py-2 text-sm text-[var(--muted-foreground)]">{{ i.note }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="px-3.5 py-2 text-sm text-[var(--muted-foreground)]">{{ health.note }}</p>
    </section>

    <section v-if="backups" class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] overflow-hidden">
      <div class="px-3.5 pt-3 pb-2 flex items-start justify-between gap-3 flex-wrap">
        <div>
          <h2 class="text-base font-medium">Backups</h2>
          <p class="text-sm text-[var(--muted-foreground)]">{{ backups.note }}</p>
        </div>
        <button v-if="canBackUp" class="btn" :disabled="asking || active" @click="backUpNow">{{ active ? 'A backup is in progress' : 'Back up now' }}</button>
      </div>
      <div v-if="backups.items.length" class="overflow-x-auto">
        <table class="w-full border-collapse">
          <thead>
            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--muted)_15%,transparent)]">
              <th class="h-9 px-3 text-left font-medium">Asked</th>
              <th class="h-9 px-3 text-left font-medium">By</th>
              <th class="h-9 px-3 text-left font-medium">State</th>
              <th class="h-9 px-3 text-left font-medium">Size</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="b in backups.items" :key="b.id" class="border-b border-[var(--border)] last:border-0">
              <td class="px-3 py-2">{{ when(b.requested_at) }}</td>
              <td class="px-3 py-2">{{ b.requested_by }}</td>
              <td class="px-3 py-2">
                <span class="badge" :class="stateTone[b.state]">{{ stateText[b.state] }}</span>
                <span v-if="b.unpicked" class="text-sm text-[var(--muted-foreground)]"> · not picked up; is the server script scheduled?</span>
              </td>
              <td class="px-3 py-2 text-sm">{{ size(b.bytes) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p v-else class="px-3.5 pb-3 text-sm text-[var(--muted-foreground)]">No backup has been asked for from here yet.</p>
    </section>

    <section v-if="readiness" class="rounded-xl bg-[var(--card)] shadow-[0_0_0_1px_color-mix(in_srgb,var(--foreground)_10%,transparent)] overflow-hidden">
      <div class="px-3.5 pt-3 pb-2">
        <h2 class="text-base font-medium">ISP readiness</h2>
        <p class="text-sm text-[var(--muted-foreground)]">
          {{ readiness.ready }} ready · {{ readiness.preparing }} still setting up
          <span v-if="readiness.total > readiness.shown"> · showing {{ readiness.shown }} of {{ readiness.total }}</span>
        </p>
      </div>
      <div class="overflow-x-auto">
        <table class="w-full border-collapse">
          <thead>
            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--muted)_15%,transparent)]">
              <th class="h-9 px-3 text-left font-medium">ISP</th>
              <th class="h-9 px-3 text-left font-medium">Stage</th>
              <th class="h-9 px-3 text-left font-medium">Still to do</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="r in readiness.items" :key="r.id" class="border-b border-[var(--border)] last:border-0 hover:bg-[color-mix(in_srgb,var(--muted)_50%,transparent)]">
              <td class="px-3 py-2"><RouterLink class="font-medium underline-offset-2 hover:underline" :to="'/platform/tenants/' + r.id">{{ r.name }}</RouterLink></td>
              <td class="px-3 py-2">{{ r.stage }}</td>
              <td class="px-3 py-2 text-sm">
                {{ r.missing.length ? r.missing.join(', ') : 'Nothing' }}
                <span v-if="r.blocked" class="text-[var(--muted-foreground)]"> · {{ r.blocked }} waiting on approvals</span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="px-3.5 py-2 text-sm text-[var(--muted-foreground)]">{{ readiness.note }}</p>
    </section>
  </div>
</template>
