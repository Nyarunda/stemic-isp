<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { api, ApiError } from '../api'
import { canPlatform } from '../session'

const props = defineProps<{ tenantId: string }>()

interface HostRow { host: string; kind: string }
interface HostSettings { admin: string | null; support: string | null; base_domains: string[]; enforced: boolean }

const hosts = ref<HostRow[]>([])
const settings = ref<HostSettings | null>(null)
const label = ref('')
const base = ref('')
const custom = ref('')
const error = ref('')
const busy = ref(false)
const canManage = computed(() => canPlatform('platform.tenants.manage'))

async function load() {
  try {
    const [h, s] = await Promise.all([
      api<{ items: HostRow[] }>('GET', `/platform/tenants/${props.tenantId}/hosts`),
      api<HostSettings>('GET', '/platform/host-settings'),
    ])
    hosts.value = h.items
    settings.value = s
    if (!base.value && s.base_domains.length) base.value = s.base_domains[0]
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function add(body: Record<string, string>) {
  busy.value = true
  error.value = ''
  try {
    await api('POST', `/platform/tenants/${props.tenantId}/hosts`, body)
    label.value = ''
    custom.value = ''
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not add the address'
  } finally {
    busy.value = false
  }
}

async function remove(host: string) {
  busy.value = true
  error.value = ''
  try {
    await api('DELETE', `/platform/tenants/${props.tenantId}/hosts/${encodeURIComponent(host)}`)
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not remove the address'
  } finally {
    busy.value = false
  }
}

onMounted(load)
watch(() => props.tenantId, load)
</script>

<template>
  <div class="card">
    <div class="card-header">
      <h2>Web addresses</h2>
      <p class="description">The addresses this ISP's staff and customers use.</p>
    </div>
    <div class="card-content">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <p v-if="settings && !settings.enforced" class="muted small">
        Separate addresses are switched off on this server (ADMIN_HOST and SUPPORT_HOST are not set), so these are saved but not yet used.
      </p>
      <table v-if="hosts.length">
        <thead><tr><th>Address</th><th>Kind</th><th /></tr></thead>
        <tbody>
          <tr v-for="h in hosts" :key="h.host">
            <td class="mono">{{ h.host }}</td>
            <td>{{ h.kind === 'custom' ? 'Own domain' : 'Platform domain' }}</td>
            <td class="actions"><button v-if="canManage" class="btn btn-ghost btn-sm" :disabled="busy" @click="remove(h.host)">Remove</button></td>
          </tr>
        </tbody>
      </table>
      <p v-else class="empty">No address yet.</p>

      <form v-if="canManage && settings" class="sect" @submit.prevent="add({ label, base_domain: base })">
        <h3 class="sect-title">Platform address</h3>
        <div class="field-row">
          <div class="field"><label for="th-label">Name</label><input id="th-label" v-model="label" class="input mono" maxlength="40" autocapitalize="none" autocomplete="off" placeholder="oxywifi" required /></div>
          <div class="field"><label for="th-base">Domain</label>
            <select id="th-base" v-model="base" class="input"><option v-for="d in settings.base_domains" :key="d" :value="d">{{ d }}</option></select>
          </div>
        </div>
        <div class="foot"><button class="btn btn-primary" :disabled="busy || !label || !base">Add address</button></div>
      </form>
      <form v-if="canManage && settings" class="sect" @submit.prevent="add({ custom_host: custom })">
        <h3 class="sect-title">Their own domain</h3>
        <div class="inline">
          <div class="field"><label for="th-custom">Domain</label><input id="th-custom" v-model="custom" class="input mono" maxlength="253" autocapitalize="none" autocomplete="off" placeholder="www.oxywifi.net" /></div>
          <button class="btn" :disabled="busy || !custom">Add domain</button>
        </div>
        <p class="muted small">Check they own it and have pointed it at this server before adding it.</p>
      </form>
    </div>
  </div>
</template>

<style scoped>
.sect { display:grid; gap:10px; padding-top:14px; margin-top:14px; border-top:1px solid var(--border); }
.foot { display:flex; justify-content:flex-end; gap:8px; }
.inline { display:flex; gap:8px; align-items:flex-end; }
.inline .field { flex:1; min-width:0; }
.status-row { display:flex; justify-content:space-between; align-items:center; gap:12px; flex-wrap:wrap; }
.sect-title { margin:0; font-size:14px; font-weight:600; }
</style>
