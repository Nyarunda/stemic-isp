<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { api } from '../api'
import { session } from '../session'

interface Item { key: string; group: string; label: string; status: 'ready' | 'attention' | 'blocked'; note: string; link: string }
interface Readiness { items: Item[]; attention: number; blocked: number; summary: string; stage: string; note: string }

const data = ref<Readiness | null>(null)
const loading = ref(true)
const error = ref('')
let generation = 0

const groups = computed(() => {
  const out: { name: string; items: Item[] }[] = []
  for (const item of data.value?.items ?? []) {
    let group = out.find((g) => g.name === item.group)
    if (!group) out.push((group = { name: item.group, items: [] }))
    group.items.push(item)
  }
  return out
})
const BADGE: Record<Item['status'], { text: string; tone: string }> = {
  ready: { text: 'Ready', tone: 'badge-success' },
  attention: { text: 'Needs attention', tone: 'badge-warning' },
  blocked: { text: 'Blocked', tone: 'badge-outline' },
}

async function load() {
  const request = ++generation
  const tenant = session.me?.active_tenant?.id
  loading.value = true
  error.value = ''
  try {
    const result = await api<Readiness>('GET', '/readiness')
    if (request === generation && tenant === session.me?.active_tenant?.id) data.value = result
  } catch (e) {
    if (request === generation) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    if (request === generation) loading.value = false
  }
}
onMounted(load)
onBeforeUnmount(() => generation++)
watch(() => session.me?.active_tenant?.id, () => { data.value = null; void load() })
import TabBar from '../components/TabBar.vue'
import { useTab } from '../tabs'
const slug = (name: string) => name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '')
const tabList = computed(() => groups.value.map((g) => {
  const todo = g.items.filter((i) => i.status === 'attention').length
  return { key: slug(g.name), label: todo ? `${g.name} (${todo})` : g.name }
}))
const { tab, setTab } = useTab(() => tabList.value.map((t) => t.key))
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Go-live checklist</h1>
        <p class="muted">What is set up and what still needs attention before a pilot. This page only reads. Live M-Pesa and router control stay blocked until they are authorised.</p>
      </div>
      <button class="btn btn-outline" type="button" :disabled="loading" @click="load">Refresh</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="data" class="notice" role="status">{{ data.summary }} <template v-if="data.attention">{{ data.attention }} to fix.</template></p>
    <p v-if="data" class="muted">{{ data.note }}</p>
    <TabBar v-if="tabList.length > 1" :tabs="tabList" :model-value="tab" label="Checklist sections" @update:model-value="setTab" />
    <div v-for="group in groups.filter((g) => slug(g.name) === tab || tabList.length < 2)" :key="group.name" class="card">
      <h2>{{ group.name }}</h2>
      <div class="table-wrap">
        <table>
          <tbody>
            <tr v-for="item in group.items" :key="item.key">
              <td><div class="cell-primary">{{ item.label }}</div><div class="cell-secondary">{{ item.note }}</div></td>
              <td><span class="badge" :class="BADGE[item.status].tone">{{ BADGE[item.status].text }}</span></td>
              <td><RouterLink v-if="item.status !== 'ready'" :to="item.link">Open</RouterLink></td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
    <p v-if="!data && loading" class="empty" role="status">Loading…</p>
  </div>
</template>
