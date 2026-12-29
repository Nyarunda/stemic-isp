<script setup lang="ts">
import Empty from '../components/Empty.vue'
import { onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type SecretSummary } from '../api'

const rows = ref<SecretSummary[]>([])
const error = ref('')
const notice = ref('')
const form = reactive({ name: '', value: '' })

async function load() {
  try {
    rows.value = await api<SecretSummary[]>('GET', '/secrets')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function save() {
  error.value = ''
  try {
    await api('PUT', `/secrets/${encodeURIComponent(form.name)}`, { value: form.value })
    notice.value = `Stored ${form.name}. The value is encrypted and cannot be viewed again.`
    form.value = ''
    form.name = ''
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Credentials</h1>
        <p class="muted">Router and service passwords, stored encrypted. Values are never shown again after saving.</p>
      </div>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="notice" class="notice">{{ notice }}</p>
    <form class="card" @submit.prevent="save">
      <div class="card-header"><h2>Store a credential</h2><p class="description">Saving an existing name replaces its value.</p></div>
      <div class="card-content form-grid">
        <input v-model="form.name" class="input mono" placeholder="name, e.g. router.kitengela" pattern="[a-z0-9][a-z0-9._\-]{0,99}" required />
        <input v-model="form.value" class="input" type="password" placeholder="Value" autocomplete="off" required />
        <button class="btn" type="submit">Save</button>
      </div>
    </form>
    <div class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>Name</th><th>Key version</th><th>Updated</th></tr></thead>
          <tbody>
            <tr v-for="r in rows" :key="r.name">
              <td class="mono">{{ r.name }}</td><td class="muted">{{ r.dek_version }}</td><td class="muted">{{ formatTime(r.updated_at) }}</td>
            </tr>
          </tbody>
        </table>
        <Empty v-if="rows.length === 0" text="No credentials stored." />
      </div>
    </div>
  </div>
</template>
