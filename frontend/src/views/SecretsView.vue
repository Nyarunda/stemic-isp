<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import { onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type SecretSummary } from '../api'

const rows = ref<SecretSummary[]>([])
const error = ref('')
const notice = ref('')
const form = reactive({ name: '', value: '' })
const adding = ref(false)
function open() { error.value = ''; form.name = ''; form.value = ''; adding.value = true }
// The value never stays in memory once the window closes.
function close() { adding.value = false; form.name = ''; form.value = ''; error.value = '' }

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
    adding.value = false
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
      <button class="btn" type="button" @click="open">Store a credential</button>
    </div>
    <p v-if="error && !adding" class="error-text" role="alert">{{ error }}</p>
    <p v-if="notice" class="notice">{{ notice }}</p>
    <AppDialog v-if="adding" title="Store a credential" @close="close">
      <form class="dialog-form" aria-label="Store a credential" @submit.prevent="save">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <p class="hint">Saving an existing name replaces its value.</p>
        <div class="field span-2"><label for="cred-name">Name</label><input id="cred-name" v-model="form.name" class="input mono" placeholder="router.kitengela" pattern="[a-z0-9][a-z0-9._\-]{0,99}" required /></div>
        <div class="field span-2"><label for="cred-value">Value</label><input id="cred-value" v-model="form.value" class="input" type="password" placeholder="Value" autocomplete="off" required /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit">Save</button>
          <button class="btn btn-outline" type="button" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>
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
