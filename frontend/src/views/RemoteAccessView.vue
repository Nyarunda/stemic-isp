<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api } from '../api'
import Empty from '../components/Empty.vue'
import { notify } from '../ui'

// How each router is reached. Read-only: private addresses only. There are no public ports; support reaches a
// router over its private tunnel.
type Row = { router_id: string; name: string; site: string; management_ip: string; api_port: number; tunnel_ip: string | null }
const rows = ref<Row[]>([])
const loading = ref(true)
const error = ref('')
const q = ref('')
const shown = computed(() => {
  const t = q.value.trim().toLowerCase()
  return t ? rows.value.filter(r => [r.name, r.site, r.management_ip, r.tunnel_ip ?? ''].some(v => v.toLowerCase().includes(t))) : rows.value
})

async function load() {
  loading.value = true; error.value = ''
  try { rows.value = await api<Row[]>('GET', '/remote-access') }
  catch (e) { error.value = e instanceof Error ? e.message : String(e) }
  finally { loading.value = false }
}
async function copy(text: string) {
  try { await navigator.clipboard.writeText(text); notify('success', 'copied') } catch { notify('error', 'copyFailed') }
}
onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Remote access</h1>
        <p class="muted">How each router is reached: its private address and port, and its WireGuard tunnel address. These are private addresses. No router is exposed on a public port.</p>
      </div>
    </div>
    <div class="filters"><input v-model="q" class="input" type="search" placeholder="Search name, site or address" aria-label="Search routers" /></div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div class="card card-flush">
      <div class="table-wrap">
        <table v-if="shown.length">
          <thead><tr><th>Router</th><th>Site</th><th>Management address</th><th>Tunnel address</th><th></th></tr></thead>
          <tbody>
            <tr v-for="r in shown" :key="r.router_id">
              <td>{{ r.name }}</td>
              <td>{{ r.site || '—' }}</td>
              <td class="mono">{{ r.management_ip }}:{{ r.api_port }}</td>
              <td><span v-if="r.tunnel_ip" class="mono">{{ r.tunnel_ip }}</span><span v-else class="badge badge-warning">No tunnel yet</span></td>
              <td><button class="btn btn-outline btn-sm" type="button" :aria-label="'Copy address of ' + r.name" @click="copy(r.management_ip + ':' + r.api_port)">Copy</button></td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" :text="rows.length ? 'No router matches.' : 'No routers registered.'" />
      </div>
    </div>
  </div>
</template>
